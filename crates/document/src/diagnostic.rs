//! Fixed categories only. The actual parser error may include document data,
//! so it must never become a report field or a dynamic JSON key.
use std::io::{Error, ErrorKind};
use zip::result::ZipError;

pub fn sample_failure(error: &anyhow::Error) -> &'static str {
    if let Some(io) = error.downcast_ref::<Error>() {
        match io.kind() {
            ErrorKind::PermissionDenied | ErrorKind::NotFound | ErrorKind::WouldBlock => return "access",
            ErrorKind::TimedOut => return "timeout",
            ErrorKind::UnexpectedEof | ErrorKind::InvalidData => return "malformed",
            _ => {}
        }
        #[cfg(windows)]
        if matches!(io.raw_os_error(), Some(32 | 33)) {
            return "access";
        }
    }
    if matches!(
        error.downcast_ref::<ZipError>(),
        Some(ZipError::InvalidPassword | ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED))
    ) {
        return "encrypted";
    }
    // Classify the user-facing document diagnostic, not nested library text.
    // "可能损坏或加密" alone does not establish a password requirement.
    let msg = error.to_string();
    let has = |words: &[&str]| words.iter().any(|word| msg.contains(word));
    if has(&["已加密", "需要密码"]) {
        "encrypted"
    } else if msg.contains("取样超时") {
        "timeout"
    } else if has(&["过大", "超限", "过多", "上限", "超过", "过长", "过深"]) {
        "limit"
    } else if msg.contains("扫描件") {
        "scan"
    } else if msg.contains("没有可提取的文字") {
        "noText"
    } else if has(&["未识别", "暂无法", "不支持", "不兼容", "无法识别", "只支持按名称"]) {
        "unsupported"
    } else if has(&["不完整", "损坏或格式不正确", "无效", "缺少", "越界", "格式不正确", "已损坏", "记录异常", "偏移异常"]) {
        "malformed"
    } else {
        "other"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_use_static_categories_only() {
        for (message, category) in [
            ("Office 文件已加密，需要密码", "encrypted"),
            ("PDF 无法读取，文件可能损坏或加密", "other"),
            ("PDF 未提取到文字，可能是扫描件，需要 OCR", "scan"),
            ("文档没有可提取的文字", "noText"),
            ("表格字典超过本次内存取样上限", "limit"),
            ("本次文档取样超时", "timeout"),
            ("RTF 文档不完整", "malformed"),
            ("未识别此内部格式", "unsupported"),
            ("C:/个人目录/文件", "other")
        ] {
            assert_eq!(sample_failure(&anyhow::anyhow!(message)), category);
        }
        assert_eq!(sample_failure(&Error::from(ErrorKind::PermissionDenied).into()), "access");
    }
}
