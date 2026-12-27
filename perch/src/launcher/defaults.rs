use super::{Catalog, Entry, Origin};

// Static allow-list. URI suffixes are constants and never concatenated with
// a user query. See https://learn.microsoft.com/windows/apps/develop/launch/launch-settings
const PAGES: &[(&str, &str, &str)] = &[
    (
        "设置",
        "",
        "系统设置|windows 设置|windows settings|settings|setting|控制设置|sz|xtsz",
    ),
    (
        "显示设置",
        "display",
        "屏幕|亮度|缩放|分辨率|显示器|display",
    ),
    ("高级显示", "display-advanced", "刷新率|帧率"),
    ("夜间模式", "nightlight", "护眼|夜灯"),
    ("声音", "sound", "音量|扬声器|音频|耳机|sound|volume"),
    ("音量混合器", "apps-volume", "应用音量|混音"),
    ("通知", "notifications", "通知中心|免打扰|notifications"),
    (
        "电源和电池",
        "powersleep",
        "电源管理|节能|睡眠|休眠|power|battery",
    ),
    ("存储", "storagesense", "存储感知|临时文件|磁盘空间|storage"),
    ("剪贴板", "clipboard", "剪切板|粘贴板|clipboard"),
    (
        "关于本机",
        "about",
        "设备规格|系统信息|电脑信息|系统版本|about",
    ),
    ("多任务处理", "multitasking", "贴靠窗口|虚拟桌面"),
    ("远程桌面", "remotedesktop", "远程连接"),
    ("蓝牙和设备", "bluetooth", "蓝牙设置|bluetooth|bt"),
    ("打印机和扫描仪", "printers", "打印设置|printer"),
    ("鼠标", "mousetouchpad", "鼠标设置|mouse"),
    ("触摸板", "devices-touchpad", "触控板|touchpad"),
    ("摄像头", "camera", "相机设置|camera"),
    (
        "网络和 Internet",
        "network-status",
        "网络设置|网络连接|网络状态|以太网设置|network",
    ),
    ("无线网络", "network-wifi", "无线网|wifi|wi-fi|wlan"),
    ("以太网", "network-ethernet", "有线网络|网线|ethernet"),
    ("代理", "network-proxy", "代理设置|网络代理|proxy"),
    ("移动热点", "network-mobilehotspot", "共享网络|热点|hotspot"),
    ("VPN", "network-vpn", "虚拟专用网络"),
    ("飞行模式", "network-airplanemode", "airplane"),
    (
        "高级网络设置",
        "network-advancedsettings",
        "网络适配器|网卡",
    ),
    ("个性化", "personalization", "外观|桌面设置|personalization"),
    ("桌面背景", "personalization-background", "壁纸|wallpaper"),
    ("颜色", "colors", "深色模式|浅色模式|强调色|colors"),
    ("主题", "themes", "系统主题|theme"),
    ("锁屏界面", "lockscreen", "锁定屏幕"),
    ("任务栏", "taskbar", "任务栏设置|taskbar"),
    ("开始菜单", "personalization-start", "开始屏幕|start menu"),
    ("字体", "fonts", "安装字体|fonts"),
    (
        "已安装的应用",
        "appsfeatures",
        "应用和功能|卸载程序|卸载应用|软件管理|installed apps",
    ),
    ("默认应用", "defaultapps", "默认浏览器|文件关联|默认程序"),
    ("启动应用", "startupapps", "自启动|开机启动|启动项|startup"),
    ("可选功能", "optionalfeatures", "添加功能"),
    (
        "账户信息",
        "yourinfo",
        "帐户|用户账户|账号|账户设置|account",
    ),
    ("登录选项", "signinoptions", "windows hello|登录密码|pin"),
    ("其他用户", "otherusers", "添加用户"),
    ("日期和时间", "dateandtime", "时钟|时区|时间设置|date|time"),
    ("语言和区域", "regionlanguage", "语言设置|地区|language"),
    ("输入", "typing", "输入法|拼写"),
    (
        "键盘",
        "easeofaccess-keyboard",
        "粘滞键|筛选键|屏幕键盘|keyboard",
    ),
    ("放大镜", "easeofaccess-magnifier", "magnifier"),
    (
        "视觉效果",
        "easeofaccess-visualeffects",
        "透明效果|动画效果",
    ),
    ("游戏模式", "gaming-gamemode", "game mode"),
    ("隐私和安全性", "privacy", "应用权限|privacy"),
    ("麦克风权限", "privacy-microphone", "录音权限|microphone"),
    ("相机权限", "privacy-webcam", "摄像头权限|webcam"),
    ("位置权限", "privacy-location", "定位权限|location"),
    (
        "Windows 更新",
        "windowsupdate",
        "系统更新|检查更新|windows update|更新设置",
    ),
    ("更新历史记录", "windowsupdate-history", "更新历史|更新记录"),
    ("系统激活", "activation", "激活设置|activation"),
];
const TOOLS: &[(&str, &str, &str, &str, i64)] = &[
    (
        "命令提示符",
        "cmd.exe",
        "cmd",
        "cmd|命令行|命令窗口|命令提示符|dos|command prompt|mltsf",
        480,
    ),
    (
        "Windows PowerShell",
        r"WindowsPowerShell\v1.0\powershell.exe",
        "powershell",
        "powershell|power shell|poweshell|pshell|winps",
        460,
    ),
    (
        "文件资源管理器",
        "explorer.exe",
        "explorer",
        "资源管理器|文件管理|我的电脑|此电脑|文件夹|explorer|zyglq",
        490,
    ),
    (
        "控制面板",
        "control.exe",
        "settings",
        "控制台|control panel|control|kzmb",
        420,
    ),
    (
        "计算器",
        "calc.exe",
        "calculator",
        "计算|calc|calculator|jsq",
        470,
    ),
    (
        "记事本",
        "notepad.exe",
        "notepad",
        "文本编辑器|notepad|jsb",
        450,
    ),
    (
        "任务管理器",
        "taskmgr.exe",
        "app",
        "任务管理|taskmgr|task manager|rwglq",
        440,
    ),
    (
        "截图工具",
        "SnippingTool.exe",
        "app",
        "截图|屏幕截图|snipping tool",
        350,
    ),
    ("系统信息", "msinfo32.exe", "app", "硬件信息|msinfo32", 0),
    (
        "磁盘清理",
        "cleanmgr.exe",
        "app",
        "磁盘清理工具|cleanmgr",
        0,
    ),
    ("画图", "mspaint.exe", "app", "画板|paint|mspaint", 0),
    ("字符映射表", "charmap.exe", "app", "特殊符号|charmap", 0),
    ("屏幕键盘", "osk.exe", "app", "虚拟键盘|osk", 0),
    ("资源监视器", "resmon.exe", "app", "资源监控|resmon", 0),
    ("远程桌面连接", "mstsc.exe", "app", "mstsc|rdp", 0),
];

pub(super) fn catalog() -> Catalog {
    let mut cat = Catalog::default();
    for &(title, page, keys) in PAGES {
        let uri = format!("ms-settings:{page}");
        let mut e = Entry::new(
            title,
            &uri,
            Origin::Settings,
            "settings",
            if page.is_empty() { 500 } else { 0 },
        );
        for value in keys.split('|') {
            e.alias(value)
        }
        e.alias(&uri);
        cat.add(e)
    }
    #[cfg(windows)]
    let Some((win, system)) = super::native::system_dirs() else {
        return cat;
    };
    #[cfg(not(windows))]
    let (win, system) = (r"C:\Windows", r"C:\Windows\System32");
    for &(title, file, icon, keys, rank) in TOOLS {
        let base = if file == "explorer.exe" {
            &win
        } else {
            &system
        };
        let path = format!(r"{base}\{file}");
        #[cfg(windows)]
        if !std::path::Path::new(&path).is_file() {
            continue;
        }
        let mut e = Entry::new(title, &path, Origin::System, icon, rank);
        for value in keys.split('|') {
            e.alias(value)
        }
        cat.add(e);
    }
    cat
}
