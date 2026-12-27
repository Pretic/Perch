//! Small CPU-only binding to the pinned, unmodified Microsoft ONNX Runtime 1.22.0.
//! Slot numbers are offsetof(OrtApi, member)/sizeof(void*) in
//! include/onnxruntime/core/session/onnxruntime_c_api.h (tag v1.22.0).
//! No custom operators or execution providers. The two allowlisted graphs both
//! define one float input "x" and one float output "fetch_name_0".
use anyhow::{ensure, Context, Result};
use libloading::Library;
use std::{
    ffi::{c_char, c_void, CStr},
    path::Path,
    ptr::null_mut,
};

type Ptr = *mut c_void;
type Status = Ptr;
#[repr(C)]
struct Base {
    get_api: unsafe extern "system" fn(u32) -> *const *const (),
}

#[derive(Clone, Copy)]
struct Api(*const *const ());
// Every signature below mirrors the C header. Handles are private to this
// module, never cross threads and are destroyed before unloading the DLL.
macro_rules! call {
    ($api:expr,$idx:literal,($($ty:ty),*) -> $ret:ty; $($arg:expr),*) => {{
        let func:unsafe extern "system" fn($($ty),*)->$ret=std::mem::transmute(*($api).0.add($idx));
        func($($arg),*)
    }};
}
impl Api {
    unsafe fn check(self, status: Status) -> Result<()> {
        if !status.is_null() {
            let p = call!(self,2,(Ptr)->*const c_char;status);
            let reason = CStr::from_ptr(p)
                .to_string_lossy()
                .chars()
                .take(260)
                .collect::<String>();
            call!(self,93,(Ptr)->();status);
            anyhow::bail!("ONNX Runtime: {reason}");
        }
        Ok(())
    }
    unsafe fn output(self, release: usize, f: impl FnOnce(*mut Ptr) -> Status) -> Result<Handle> {
        let mut p = null_mut();
        self.check(f(&mut p))?;
        ensure!(!p.is_null(), "ONNX Runtime 未返回对象");
        let free =
            std::mem::transmute::<*const (), unsafe extern "system" fn(Ptr)>(*self.0.add(release));
        Ok(Handle(p, free))
    }
}
struct Handle(Ptr, unsafe extern "system" fn(Ptr));
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) }
    }
}
pub(super) struct Runtime {
    api: Api,
    det: Handle,
    rec: Handle,
    mem: Handle,
    _env: Handle,
    _lib: Library,
}
impl Runtime {
    // SAFETY: caller verifies runtime and model bytes, and keeps the
    // runtime file open without write/delete sharing throughout this call.
    pub(super) unsafe fn open(path: &Path, det: &[u8], rec: &[u8]) -> Result<Self> {
        #[cfg(windows)]
        let lib: Library = libloading::os::windows::Library::load_with_flags(path, 0x800)
            .context("加载增强引擎失败。请检查 Windows 版本和 Microsoft Visual C++ x64 运行库")?
            .into();
        #[cfg(not(windows))]
        let lib = Library::new(path)?;
        let entry = lib.get::<unsafe extern "system" fn() -> *const Base>(b"OrtGetApiBase\0")?;
        let api = Api(((*entry()).get_api)(22));
        ensure!(!api.0.is_null(), "ONNX Runtime 版本不匹配");
        let env = api.output(
            92,
            |out| call!(api,3,(i32,*const c_char,*mut Ptr)->Status;3,c"Perch".as_ptr(),out),
        )?;
        api.check(call!(api,6,(Ptr)->Status;env.0))?; // DisableTelemetryEvents
        let mem = api.output(94, |out| call!(api,69,(i32,i32,*mut Ptr)->Status;1,0,out))?;
        let options = api.output(100, |out| call!(api,10,(*mut Ptr)->Status;out))?;
        api.check(call!(api,24,(Ptr,i32)->Status;options.0,2))?; // intra-op
        api.check(call!(api,23,(Ptr,i32)->Status;options.0,99))?; // ORT_ENABLE_ALL
        api.check(call!(api,17,(Ptr)->Status;options.0))?; // no memory pattern cache
        api.check(call!(api,19,(Ptr)->Status;options.0))?; // no arena retaining largest page
        api.check(call!(api,130,(Ptr,*const c_char,*const c_char)->Status;options.0,c"session.intra_op.allow_spinning".as_ptr(),c"0".as_ptr()))?;
        let model = |bytes: &[u8]| {
            api.output(95,|out|call!(api,8,(Ptr,*const u8,usize,Ptr,*mut Ptr)->Status;env.0,bytes.as_ptr(),bytes.len(),options.0,out))
        };
        let det = model(det)?;
        let rec = model(rec)?;
        drop(options);
        Ok(Self {
            api,
            det,
            rec,
            mem,
            _env: env,
            _lib: lib,
        })
    }
    pub(super) fn run<T>(
        &self,
        detect: bool,
        w: usize,
        h: usize,
        mut input: Vec<f32>,
        consume: impl FnOnce(&[i64], &[f32]) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            (1..=4096).contains(&w) && (1..=4096).contains(&h) && input.len() == w * h * 3,
            "输入图像尺寸异常"
        );
        let api = self.api;
        let session = if detect { self.det.0 } else { self.rec.0 };
        let shape = [1i64, 3, h as i64, w as i64];
        // SAFETY: data and names live until Run returns, input buffer
        // outlives its tensor. Output is borrowed only while the OrtValue
        // is alive, type and element count are checked before exposing it.
        unsafe {
            let x=api.output(96,|out|call!(api,49,(Ptr,Ptr,usize,*const i64,usize,i32,*mut Ptr)->Status;self.mem.0,input.as_mut_ptr().cast(),input.len()*4,shape.as_ptr(),4,1,out))?;
            let y=api.output(96,|out|call!(api,9,(Ptr,Ptr,*const *const c_char,*const Ptr,usize,*const *const c_char,usize,*mut Ptr)->Status;session,null_mut(),&c"x".as_ptr(),&x.0,1,&c"fetch_name_0".as_ptr(),1,out))?;
            let info = api.output(99, |out| call!(api,65,(Ptr,*mut Ptr)->Status;y.0,out))?;
            let (mut dtype, mut nd) = (0i32, 0usize);
            api.check(call!(api,60,(Ptr,*mut i32)->Status;info.0,&mut dtype))?;
            api.check(call!(api,61,(Ptr,*mut usize)->Status;info.0,&mut nd))?;
            ensure!(dtype == 1 && (3..=4).contains(&nd), "输出格式错误");
            let mut dims = [0i64; 4];
            api.check(call!(api,62,(Ptr,*mut i64,usize)->Status;info.0,dims.as_mut_ptr(),nd))?;
            let dims = &dims[..nd];
            let n = dims
                .iter()
                .try_fold(1usize, |a, &b| a.checked_mul(usize::try_from(b).ok()?))
                .context("输出大小异常")?;
            let mut p = null_mut();
            api.check(call!(api,51,(Ptr,*mut Ptr)->Status;y.0,&mut p))?;
            ensure!(
                !p.is_null() && (1..=16_000_000).contains(&n),
                "无效的模型输出"
            );
            consume(dims, std::slice::from_raw_parts(p.cast::<f32>(), n))
        }
    }
}
