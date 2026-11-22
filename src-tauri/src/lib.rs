// 上课鸭 桌面端：文档（PPT / Word）→ PDF 转换（WPS/Office COM → LibreOffice 兜底）
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tauri::{Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

/// 隐藏子进程的控制台窗口（CREATE_NO_WINDOW）。
/// 不隐藏时每次 powershell / where / cmd 调用都会闪一个黑色控制台窗口；
/// 探测多个 ProgID 时就会看到“窗口反复打开关闭”。
#[cfg(target_os = "windows")]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000);
}
#[cfg(not(target_os = "windows"))]
fn hide_console(_cmd: &mut Command) {}

/// 探测结果：前端设置页/课堂页展示可用转换器
#[tauri::command]
fn detect_ppt_converters() -> serde_json::Value {
    let soffice = find_soffice();
    // 只读注册表，一次进程拿到全部 ProgID 状态（以前逐个 CreateObject 会把 WPS/Office 真启动起来）
    let com = com_progid_map();
    let has = |id: &str| *com.get(id).unwrap_or(&false);
    let wps_ok = has("KWPP.Application") || has("WPP.Application");
    let office_ok = has("PowerPoint.Application");
    // Word 侧单独探测：只装了 WPS 演示没装 WPS 文字，或只装了 PowerPoint 没装 Word 的情况都存在
    let wps_word = has("KWPS.Application") || has("WPS.Application");
    let office_word = has("Word.Application");
    serde_json::json!({
        "wps": wps_ok,
        "office": office_ok,
        "wpsWord": wps_word,
        "officeWord": office_word,
        "libreoffice": soffice.is_some(),
        "libreofficePath": soffice.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        "platform": if cfg!(target_os = "macos") { "macos" } else { "windows" },
        "downloadUrl": "https://www.libreoffice.org/download/download-libreoffice/",
    })
}

/// 打开外部链接。只放行 LibreOffice 官方域名，避免被当成任意 URL 打开器。
#[tauri::command]
fn open_external(url: String) -> Result<(), String> {
    let allowed = [
        "https://www.libreoffice.org/",
        "https://libreoffice.org/",
        "https://download.libreoffice.org/",
        "https://zh-cn.libreoffice.org/",
        "https://download.documentfoundation.org/",
    ]
    .iter()
    .any(|p| url.starts_with(p));
    if !allowed {
        return Err("不允许打开该链接".into());
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&url)
            .spawn()
            .map_err(|e| format!("打开链接失败: {e}"))?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", &url]);
        hide_console(&mut cmd);
        cmd.spawn().map_err(|e| format!("打开链接失败: {e}"))?;
    }
    Ok(())
}

/// curl 可执行文件路径（Windows 10+ 自带 System32\curl.exe；macOS 用系统 curl）
fn curl_exe() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let p = PathBuf::from(root).join("System32").join("curl.exe");
        if p.exists() {
            return p;
        }
        PathBuf::from("curl.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        PathBuf::from("/usr/bin/curl")
    }
}

/// 拉取更新信息（version.json 文本）。走系统 curl，避免 webview 的跨域限制。
#[tauri::command]
fn fetch_url_text(url: String) -> Result<String, String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("只支持 http/https 链接".into());
    }
    let mut cmd = Command::new(curl_exe());
    cmd.args(["-sSL", "-m", "20", "--connect-timeout", "8", &url]);
    #[cfg(target_os = "windows")]
    hide_console(&mut cmd);
    cmd.stdin(Stdio::null());
    let out = cmd.output().map_err(|e| format!("请求失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "请求失败（{}）：{}",
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| "返回内容不是有效文本".to_string())
}

/// 下载新版本安装包到临时目录并启动安装程序，返回安装包完整路径
#[tauri::command]
fn download_and_install(url: String, version: String) -> Result<String, String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("只支持 http/https 链接".into());
    }
    let ver: String = version
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if ver.is_empty() {
        return Err("版本号无效".into());
    }
    #[cfg(target_os = "macos")]
    let file_name = format!("shangkeya_{ver}.dmg");
    #[cfg(not(target_os = "macos"))]
    let file_name = format!("shangkeya_{ver}_setup.exe");
    let dest = std::env::temp_dir().join(file_name);
    let _ = std::fs::remove_file(&dest);
    let mut cmd = Command::new(curl_exe());
    cmd.args([
        "-sSL",
        "-m",
        "600",
        "--connect-timeout",
        "10",
        "-o",
        &dest.to_string_lossy(),
        &url,
    ]);
    #[cfg(target_os = "windows")]
    hide_console(&mut cmd);
    cmd.stdin(Stdio::null());
    let out = cmd.output().map_err(|e| format!("下载失败: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&dest);
        return Err(format!(
            "下载失败（{}）：{}",
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let size = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
    if size < 1024 * 64 {
        let _ = std::fs::remove_file(&dest);
        return Err(format!("安装包不完整（{size} 字节）"));
    }
    // 启动安装程序：Windows 用 start（与安装包同目录、独立进程）；macOS 用 open
    #[cfg(target_os = "windows")]
    {
        let mut run = Command::new("cmd");
        run.args(["/C", "start", "", &dest.to_string_lossy()]);
        hide_console(&mut run);
        run.spawn().map_err(|e| format!("启动安装程序失败: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&dest)
            .spawn()
            .map_err(|e| format!("启动安装程序失败: {e}"))?;
    }
    Ok(dest.to_string_lossy().into_owned())
}

/// 把课件文档（PPT / Word）转换为 PDF，返回 PDF 字节
#[tauri::command]
fn convert_ppt_to_pdf(src: String) -> Result<Vec<u8>, String> {
    let out = convert_ppt(src.as_str()).map_err(|e| format!("文档转换失败: {e}"))?;
    std::fs::read(&out).map_err(|e| format!("读取转换结果失败: {e}"))
}

/// 主转换流程：COM（WPS/Office）→ LibreOffice 兜底
fn convert_ppt(src: &str) -> Result<PathBuf, String> {
    let src_path = Path::new(src);
    if !src_path.exists() {
        return Err(format!("文件不存在: {src}"));
    }
    let ext = src_path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !["ppt", "pptx", "doc", "docx"].contains(&ext.as_str()) {
        return Err(format!("不支持的文件类型: .{ext}（仅支持 ppt/pptx/doc/docx）"));
    }
    // Word 走 Writer 系（WPS 文字 / Word），演示文稿走 Impress 系（WPS 演示 / PowerPoint）
    let is_word = ext.starts_with("doc");
    let stem = src_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "doc".into());
    let out = std::env::temp_dir().join(format!("shangkeya_{}_{}.pdf", stem, std::process::id()));

    // ①② WPS / MS Office COM（仅非 macOS：macOS 的 Office / WPS 不支持 COM 自动化）
    #[cfg(not(target_os = "macos"))]
    {
        // 只探测一次（只读注册表、隐藏控制台），避免每次转换都去启动转换器“试探”
        let com = com_progid_map();
        let has = |id: &str| *com.get(id).unwrap_or(&false);
        if is_word {
            for progid in ["KWPS.Application", "WPS.Application"] {
                if has(progid) {
                    let r = convert_via_word_com(progid, src, out.as_path());
                    if r.is_ok()
                        && out.exists()
                        && out.metadata().map(|m| m.len() > 0).unwrap_or(false)
                    {
                        return Ok(out);
                    }
                    let _ = std::fs::remove_file(&out);
                }
            }
            if has("Word.Application") {
                let r = convert_via_word_com("Word.Application", src, out.as_path());
                if r.is_ok() && out.exists() && out.metadata().map(|m| m.len() > 0).unwrap_or(false)
                {
                    return Ok(out);
                }
                let _ = std::fs::remove_file(&out);
            }
        } else {
            for progid in ["KWPP.Application", "WPP.Application"] {
                if has(progid) {
                    let r = convert_via_com(progid, src, out.as_path());
                    if r.is_ok()
                        && out.exists()
                        && out.metadata().map(|m| m.len() > 0).unwrap_or(false)
                    {
                        return Ok(out);
                    }
                    let _ = std::fs::remove_file(&out);
                }
            }
            if has("PowerPoint.Application") {
                let r = convert_via_com("PowerPoint.Application", src, out.as_path());
                if r.is_ok() && out.exists() && out.metadata().map(|m| m.len() > 0).unwrap_or(false)
                {
                    return Ok(out);
                }
                let _ = std::fs::remove_file(&out);
            }
        }
    }
    // ③ LibreOffice 兜底（Windows / macOS 通用；自动按文档类型选 Writer / Impress 引擎）
    if let Some(soffice) = find_soffice() {
        let r = convert_via_soffice(soffice.as_path(), src, out.as_path());
        if r.is_ok() && out.exists() {
            return Ok(out);
        }
        let _ = std::fs::remove_file(&out);
    }
    let hint = if cfg!(target_os = "macos") {
        "未找到可用的文档转换器：macOS 需安装 LibreOffice（官网 libreoffice.org 下载，或执行 brew install --cask libreoffice），装好后再转换即可"
            .to_string()
    } else if is_word {
        "未找到可用的文档转换器（Word 文档需安装 WPS 文字 / Microsoft Word，或使用 LibreOffice）"
            .to_string()
    } else {
        "未找到可用的文档转换器（请安装 WPS/Office，或使用 LibreOffice）".to_string()
    };
    Err(hint)
}

/// 通过 PowerShell COM 调用 WPS/Office 另存为 PDF（带超时保护；仅非 macOS）
#[cfg(not(target_os = "macos"))]
fn convert_via_com(progid: &str, src: &str, out: &Path) -> Result<(), String> {
    // 安全：路径经环境变量传递，避免命令注入
    // Visible 赋值对 WPS 可能抛 E_FAIL（KWPP 不支持），容错忽略；
    // Open/SaveAs/Export 双保存方式兼容 WPS 与 MS Office。
    let script = r#"
$ErrorActionPreference = 'Stop'
$app = New-Object -ComObject $env:SKY_PROGID
$doc = $null
$before = 0
try {
  try { $before = $app.Presentations.Count } catch {}
  try { $app.Visible = $false } catch {}
  try { $app.DisplayAlerts = 0 } catch {}
  try { $app.WindowState = 2 } catch {}
  $doc = $app.Presentations.Open($env:SKY_SRC, $true, $false, $false)
  try { $doc.SaveAs($env:SKY_OUT, 32) }
  catch { $doc.ExportAsFixedFormat($env:SKY_OUT, 2) }
  $doc.Close()
  # 只有原本没有任何演示文稿时才退出整个应用：否则会连带关掉用户正在编辑的文档
  if ($before -eq 0) { try { $app.Quit() } catch {} }
  exit 0
} catch {
  try { if ($doc) { $doc.Close() } } catch {}
  if ($before -eq 0) { try { $app.Quit() } catch {} }
  exit 1
}
"#;
    let mut cmd = Command::new("powershell");
    cmd.arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(script)
        .env("SKY_PROGID", progid)
        .env("SKY_SRC", src)
        .env("SKY_OUT", out.to_string_lossy().into_owned())
        .env("SKY_TMP", std::env::temp_dir().to_string_lossy().into_owned());
    hide_console(&mut cmd);
    let ok = run_with_timeout(&mut cmd, 90).map_err(|e| format!("COM 转换失败（{progid}）: {e}"))?;
    if ok {
        Ok(())
    } else {
        Err(format!("COM 转换失败（{progid}）"))
    }
}

/// 通过 PowerShell COM 调用 WPS 文字 / MS Word 另存为 PDF（带超时保护；仅非 macOS）
#[cfg(not(target_os = "macos"))]
fn convert_via_word_com(progid: &str, src: &str, out: &Path) -> Result<(), String> {
    // 安全：路径经环境变量传递，避免命令注入。
    // WPS 文字与 MS Word 的导出接口不完全一致：依次尝试 SaveAs2 / SaveAs / ExportAsFixedFormat
    // （17 = wdFormatPDF / wdExportFormatPDF）
    let script = r#"
$ErrorActionPreference = 'Stop'
$app = New-Object -ComObject $env:SKY_PROGID
$doc = $null
$ok = $false
$before = 0
try {
  try { $before = $app.Documents.Count } catch {}
  try { $app.Visible = $false } catch {}
  try { $app.DisplayAlerts = 0 } catch {}
  try { $app.WindowState = 2 } catch {}
  $m = [System.Reflection.Missing]::Value
  # 第 12 个参数 Visible=$false，否则 Word / WPS 文字会把文档窗口真的显示出来
  try { $doc = $app.Documents.Open($env:SKY_SRC, $false, $true, $false, $m, $m, $m, $m, $m, $m, $m, $false) } catch { $doc = $null }
  if (-not $doc) { $doc = $app.Documents.Open($env:SKY_SRC) }
  try { $doc.SaveAs2($env:SKY_OUT, 17); $ok = $true } catch {}
  if (-not $ok) { try { $doc.SaveAs($env:SKY_OUT, 17); $ok = $true } catch {} }
  if (-not $ok) { try { $doc.ExportAsFixedFormat($env:SKY_OUT, 17); $ok = $true } catch {} }
} catch {}
try { if ($doc) { $doc.Close(0) } } catch {}
# 只有原本没有任何文档时才退出整个应用：否则会连带关掉用户正在编辑的文档
if ($before -eq 0) { try { $app.Quit() } catch {} }
if ($ok) { exit 0 } else { exit 1 }
"#;
    let mut cmd = Command::new("powershell");
    cmd.arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(script)
        .env("SKY_PROGID", progid)
        .env("SKY_SRC", src)
        .env("SKY_OUT", out.to_string_lossy().into_owned())
        .env("SKY_TMP", std::env::temp_dir().to_string_lossy().into_owned());
    hide_console(&mut cmd);
    let ok = run_with_timeout(&mut cmd, 90).map_err(|e| format!("COM 转换失败（{progid}）: {e}"))?;
    if ok {
        Ok(())
    } else {
        Err(format!("COM 转换失败（{progid}）"))
    }
}

/// 通过 LibreOffice headless 转换（带超时保护；Windows / macOS 通用）
fn convert_via_soffice(soffice: &Path, src: &str, out: &Path) -> Result<(), String> {
    let outdir = out.parent().unwrap_or_else(|| Path::new("."));
    // 独立配置目录：避免与已运行的 LibreOffice / 首次启动向导抢配置锁，
    // macOS 上 headless 与 GUI 共用一个 profile 会卡住不返回。
    let profile = std::env::temp_dir().join("shangkeya_lo_profile");
    let _ = std::fs::create_dir_all(&profile);
    // file:// + 正斜杠绝对路径：macOS 形如 file:///var/...，Windows 形如 file:///C:/...
    let raw = profile.to_string_lossy().replace('\\', "/").replace(' ', "%20");
    let profile_url = if raw.starts_with('/') {
        format!("file://{raw}")
    } else {
        format!("file:///{raw}")
    };
    let mut cmd = Command::new(soffice);
    cmd.arg(format!("-env:UserInstallation={profile_url}"))
        .arg("--headless")
        .arg("--norestore")
        .arg("--invisible")
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(outdir)
        .arg(src);
    // soffice.com 是控制台程序，不隐藏会闪一个黑框
    hide_console(&mut cmd);
    let ok = run_with_timeout(&mut cmd, 120)
        .map_err(|e| format!("无法启动 LibreOffice: {e}"))?;
    if !ok {
        return Err("LibreOffice 转换失败".into());
    }
    // soffice 输出为 <源名>.pdf，重命名为期望路径
    let src_path = Path::new(src);
    let produced = outdir.join(format!(
        "{}.pdf",
        src_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "ppt".into())
    ));
    // Windows 的 soffice.exe 是启动器，可能先返回再在后台写文件；这里补一段等待
    for _ in 0..100 {
        if produced.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }
    if produced.exists() && produced != out {
        std::fs::copy(&produced, out)
            .map_err(|e| format!("重命名转换结果失败: {e}"))?;
        let _ = std::fs::remove_file(&produced);
    }
    Ok(())
}

/// 运行子进程并在超时后强制结束；返回进程是否成功退出（exit 0）
fn run_with_timeout(cmd: &mut Command, secs: u64) -> Result<bool, String> {
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("启动失败: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        match child.try_wait().map_err(|e| format!("等待进程失败: {e}"))? {
            Some(status) => return Ok(status.success()),
            None => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("转换超时（>{secs}s）"));
                }
                thread::sleep(Duration::from_millis(300));
            }
        }
    }
}

/// 一次性探测所有相关 COM ProgID 是否注册。
/// 只读注册表、只起一个隐藏窗口的进程，绝不 CreateObject：
/// 以前逐个 New-Object 探测会把 WPS / Office 真正启动再退出，用户看到的就是窗口反复开关。
fn com_progid_map() -> std::collections::HashMap<String, bool> {
    // 进程内缓存：探测结果运行期不会变（新装 WPS/Office 需重启应用），
    // 也算掉每次打开课件都再等一次 PowerShell 冷启动。
    static CACHE: std::sync::OnceLock<std::collections::HashMap<String, bool>> =
        std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            const IDS: [&str; 6] = [
                "KWPP.Application",
                "WPP.Application",
                "PowerPoint.Application",
                "KWPS.Application",
                "WPS.Application",
                "Word.Application",
            ];
            let mut map: std::collections::HashMap<String, bool> =
                IDS.iter().map(|id| (id.to_string(), false)).collect();
            if cfg!(target_os = "macos") {
                return map;
            }
            // 直接走 .NET 注册表 API：比 Test-Path 走 PowerShell provider 快，
            // 且全程只读、不创建任何 COM 对象（不会把 WPS / Office 启动起来）。
            let script = r#"
$ids = @('KWPP.Application','WPP.Application','PowerPoint.Application','KWPS.Application','WPS.Application','Word.Application')
$lm = [Microsoft.Win32.Registry]::LocalMachine
$cu = [Microsoft.Win32.Registry]::CurrentUser
foreach ($id in $ids) {
  $hit = 0
  foreach ($h in @($lm, $cu)) {
    $k = $h.OpenSubKey('SOFTWARE\Classes\' + $id)
    if ($k) { $hit = 1; $k.Close(); break }
  }
  Write-Output ($id + '=' + $hit)
}
"#;
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]);
            hide_console(&mut cmd);
            if let Ok(o) = cmd.output() {
                for line in String::from_utf8_lossy(&o.stdout).lines() {
                    if let Some((k, v)) = line.trim().split_once('=') {
                        if let Some(slot) = map.get_mut(k.trim()) {
                            *slot = v.trim() == "1";
                        }
                    }
                }
            }
            map
        })
        .clone()
}

/// 探测 LibreOffice 可执行文件（打包兜底目录 → 常见安装路径 → PATH）
fn find_soffice() -> Option<PathBuf> {
    // 1. 可执行文件同级内置 LibreOffice（打包兜底）
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            #[cfg(target_os = "macos")]
            for rel in [
                "libreoffice/LibreOffice.app/Contents/MacOS/soffice",
                "libreoffice/MacOS/soffice",
                "libreoffice/soffice",
            ] {
                let p = dir.join(rel);
                if p.exists() {
                    return Some(p);
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                for name in ["soffice.com", "soffice.exe"] {
                    let p = dir.join("libreoffice").join("program").join(name);
                    if p.exists() {
                        return Some(p);
                    }
                }
            }
        }
    }
    // 2. 常见安装路径
    #[cfg(target_os = "macos")]
    {
        for p in [
            "/Applications/LibreOffice.app/Contents/MacOS/soffice",
            "/opt/homebrew/bin/soffice",
            "/usr/local/bin/soffice",
        ] {
            let path = PathBuf::from(p);
            if path.exists() {
                return Some(path);
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let path = PathBuf::from(home)
                .join("Applications")
                .join("LibreOffice.app")
                .join("Contents")
                .join("MacOS")
                .join("soffice");
            if path.exists() {
                return Some(path);
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        // .com 是控制台版，会等待转换完成并返回真实退出码；.exe 只是启动器（会提前返回）
        for p in [
            r"C:\Program Files\LibreOffice\program\soffice.com",
            r"C:\Program Files (x86)\LibreOffice\program\soffice.com",
            r"C:\Program Files\LibreOffice\program\soffice.exe",
            r"C:\Program Files (x86)\LibreOffice\program\soffice.exe",
        ] {
            let path = PathBuf::from(p);
            if path.exists() {
                return Some(path);
            }
        }
    }
    // 3. PATH 查找（macOS 用 which，Windows 用 where）
    #[cfg(target_os = "macos")]
    let finder = "which";
    #[cfg(not(target_os = "macos"))]
    let finder = "where";
    let mut wcmd = Command::new(finder);
    wcmd.arg("soffice");
    hide_console(&mut wcmd);
    let status = wcmd.output().ok()?;
    if status.status.success() {
        let first = String::from_utf8_lossy(&status.stdout)
            .lines()
            .next()?
            .trim()
            .to_string();
        if !first.is_empty() {
            return Some(PathBuf::from(first));
        }
    }
    None
}

/// 本机课件目录树节点
#[derive(serde::Serialize)]
struct CwNode {
    name: String,
    path: String,
    kind: String, // folder | tiff | tif | pdf | png | jpg | jpeg
    children: Option<Vec<CwNode>>,
}

/// 扫描本机课件根目录（D:\新版课件\高中物理，对应 版本/年级/学期/章节 层级）
#[tauri::command]
fn scan_courseware_tree() -> Result<Vec<CwNode>, String> {
    let root = r"D:\新版课件\高中物理";
    if !Path::new(root).exists() {
        return Ok(vec![]);
    }
    scan_courseware_dir(root, 0)
}

fn scan_courseware_dir(dir: &str, depth: usize) -> Result<Vec<CwNode>, String> {
    if depth > 10 {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for entry in std::fs::read_dir(dir).map_err(|e| format!("读取目录 {dir} 失败: {e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            let children = scan_courseware_dir(path.to_string_lossy().as_ref(), depth + 1)?;
            out.push(CwNode {
                name,
                path: path.to_string_lossy().into_owned(),
                kind: "folder".into(),
                children: Some(children),
            });
        } else {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if matches!(ext.as_str(), "tiff" | "tif" | "pdf" | "png" | "jpg" | "jpeg" | "html" | "htm") {
                out.push(CwNode {
                    name,
                    path: path.to_string_lossy().into_owned(),
                    kind: ext,
                    children: None,
                });
            }
        }
    }
    // 目录在前、名称排序
    out.sort_by(|a, b| {
        let ak = if a.kind == "folder" { 0 } else { 1 };
        let bk = if b.kind == "folder" { 0 } else { 1 };
        ak.cmp(&bk).then(a.name.cmp(&b.name))
    });
    Ok(out)
}

/// 读取本机课件文件字节（TIFF/PDF/图片 → 前端解码渲染）
#[tauri::command]
fn read_courseware_file(path: String) -> Result<Vec<u8>, String> {
    std::fs::read(&path).map_err(|e| format!("读取文件失败: {e}"))
}

/// —— 目录导入：选择本地课件根目录 → 验证（子孙含 ppt/pdf/tiff 且 tiff 尺寸满足）→ 生成 版本/年级/学期 树 ——
#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct ImportedNode {
    name: String,
    kind: String,
    path: String,
    children: Option<Vec<ImportedNode>>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct ImportedSemester {
    semester: String,
    nodes: Vec<ImportedNode>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct ImportedGrade {
    grade: String,
    semesters: Vec<ImportedSemester>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct ImportedVersion {
    version: String,
    grades: Vec<ImportedGrade>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct ImportResult {
    ok: bool,
    message: String,
    versions: Vec<ImportedVersion>,
}

/// 目录导入缓存：扫描结果存 %APPDATA%\shangkeya\import-cache\<dir-key>.json；
/// 下次导入同一目录时，若顶层签名未变则直接读缓存返回（避免大目录重复全量扫描）
fn import_cache_file(dir: &str) -> std::path::PathBuf {
    let key: String = dir
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    std::path::Path::new(&base)
        .join("shangkeya")
        .join("import-cache")
        .join(format!("{}.json", key))
}

/// 删除指定目录的导入缓存文件（删除课件目录时同步清理扫描记录）
#[tauri::command]
fn remove_import_cache(dir: String) -> Result<(), String> {
    let file = import_cache_file(&dir);
    match std::fs::remove_file(&file) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("删除课件目录缓存失败: {}", e)),
    }
}

/// 顶层签名：根目录直接子项（名称 + 是否目录），排序后比较——
/// 目录结构变更（增删版本/年级/学期层）即失效；深层课件文件增删不改变签名（缓存仍可用）
fn dir_top_signature(dir: &str) -> Vec<String> {
    let mut v = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            v.push(format!("{}{}", if is_dir { 'D' } else { 'F' }, name));
        }
    }
    v.sort();
    v
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ImportCache {
    dir: String,
    sig: Vec<String>,
    result: ImportResult,
}

fn read_import_cache(file: &std::path::Path, dir: &str) -> Option<ImportResult> {
    let text = std::fs::read_to_string(file).ok()?;
    let cache: ImportCache = serde_json::from_str(&text).ok()?;
    if cache.dir != dir {
        return None;
    }
    if cache.sig != dir_top_signature(dir) {
        return None;
    }
    Some(cache.result)
}

fn write_import_cache(file: &std::path::Path, dir: &str, result: &ImportResult) {
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let cache = ImportCache {
        dir: dir.to_string(),
        sig: dir_top_signature(dir),
        result: result.clone(),
    };
    if let Ok(text) = serde_json::to_string(&cache) {
        let _ = std::fs::write(file, text);
    }
}

/// 导入并验证课件目录：第一层版本 → 第二层年级 → 第三层学期（含章节/课件文件）
#[tauri::command]
fn import_courseware_dir(dir: String) -> Result<ImportResult, String> {
    let root = Path::new(&dir);
    if !root.is_dir() {
        return Ok(ImportResult {
            ok: false,
            message: format!("目录不存在: {dir}"),
            versions: vec![],
        });
    }
    // 缓存命中：目录顶层结构未变 → 直接返回上次扫描结果（不重复全量扫描）
    let cache_file = import_cache_file(&dir);
    if let Some(cached) = read_import_cache(&cache_file, &dir) {
        return Ok(cached);
    }
    let mut versions: Vec<ImportedVersion> = vec![];

    for ver in read_dirs(root) {
        let mut grades: Vec<ImportedGrade> = vec![];
        for grd in read_dirs(&ver) {
            let mut semesters: Vec<ImportedSemester> = vec![];
            for sem in read_dirs(&grd) {
                let mut nodes = vec![];
                scan_import_nodes(&sem, 0, &mut nodes);
                semesters.push(ImportedSemester {
                    semester: file_name(&sem),
                    nodes,
                });
            }
            grades.push(ImportedGrade {
                grade: file_name(&grd),
                semesters,
            });
        }
        versions.push(ImportedVersion {
            version: file_name(&ver),
            grades,
        });
    }

    // 不做课件验证（用户已确认「选择文件夹不做验证」），仅返回目录结构
    let result = ImportResult {
        ok: true,
        message: format!("目录已保存：{dir}"),
        versions,
    };
    // 扫描结果写入缓存文件：下次同一目录直接读取，无需重新扫描
    write_import_cache(&cache_file, &dir, &result);
    Ok(result)
}

/// 递归扫描学期目录下的章节/课件文件（只收集目录结构与课件文件，不做验证）
fn scan_import_nodes(
    dir: &std::path::Path,
    depth: usize,
    out: &mut Vec<ImportedNode>,
) {
    if depth > 12 {
        return;
    }
    for entry in std::fs::read_dir(dir).map_err(|_| ()).ok().into_iter().flatten() {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            let mut children = vec![];
            scan_import_nodes(&path, depth + 1, &mut children);
            if !children.is_empty() {
                out.push(ImportedNode {
                    name,
                    kind: "folder".into(),
                    path: String::new(),
                    children: Some(children),
                });
            }
        } else {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if matches!(ext.as_str(), "ppt" | "pptx" | "pdf" | "tiff" | "tif" | "png" | "jpg" | "jpeg" | "html" | "htm") {
                out.push(ImportedNode {
                    name,
                    kind: ext,
                    path: path.to_string_lossy().into_owned(),
                    children: None,
                });
            }
        }
    }
    // 目录在前
    out.sort_by(|a, b| {
        let ak = if a.children.is_some() { 0 } else { 1 };
        let bk = if b.children.is_some() { 0 } else { 1 };
        ak.cmp(&bk).then(a.name.cmp(&b.name))
    });
}

fn read_dirs(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 尺寸规则：讲解页 878x494、问题页 878x600（高>494）、答案页宽<878
#[cfg(test)]
fn tiff_sizes_valid(sizes: &[(u32, u32)]) -> bool {
    if sizes.is_empty() {
        return false;
    }
    let mut has_wide = false;
    for &(w, _h) in sizes.iter() {
        if w == 878 {
            has_wide = true;
        }
        if w > 878 {
            return false;
        }
    }
    has_wide
}

/// 解析多页 TIFF 各页尺寸（宽/高），仅按 IFD 偏移 seek 精确读取，不做整文件解码
#[cfg(test)]
fn tiff_page_sizes(path: &std::path::Path) -> Option<Vec<(u32, u32)>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 8];
    file.read_exact(&mut head).ok()?;
    let le = match (head[0], head[1]) {
        (0x49, 0x49) => true,
        (0x4D, 0x4D) => false,
        _ => return None,
    };
    let mut off = rd_u32(&head, 4, le) as u64;
    let mut sizes = vec![];
    let mut seen = std::collections::HashSet::new();
    while off > 0 && off < 16 * 1024 * 1024 && !seen.contains(&off) {
        seen.insert(off);
        file.seek(SeekFrom::Start(off)).ok()?;
        let mut cnt_buf = [0u8; 2];
        file.read_exact(&mut cnt_buf).ok()?;
        let cnt = rd_u16(&cnt_buf, 0, le) as usize;
        let mut entries = vec![0u8; cnt * 12 + 4];
        file.read_exact(&mut entries).ok()?;
        let mut w = 0u32;
        let mut h = 0u32;
        for i in 0..cnt {
            let e = i * 12;
            match rd_u16(&entries, e, le) {
                256 => w = rd_u32(&entries, e + 8, le),
                257 => h = rd_u32(&entries, e + 8, le),
                _ => {}
            }
        }
        sizes.push((w, h));
        off = rd_u32(&entries, cnt * 12, le) as u64;
    }
    Some(sizes)
}

#[cfg(test)]
fn rd_u16(d: &[u8], o: usize, le: bool) -> u16 {
    if le {
        u16::from_le_bytes([d[o], d[o + 1]])
    } else {
        u16::from_be_bytes([d[o], d[o + 1]])
    }
}

#[cfg(test)]
fn rd_u32(d: &[u8], o: usize, le: bool) -> u32 {
    if le {
        u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
    } else {
        u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
    }
}


#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn tiff_sample_sizes_valid() {
        let p = Path::new(
            r"D:\新版课件\高中物理\1通用版\1高一\1_暑期\1_衔接\1_数学要求及复习\1_力与运动的复习\力与运动的复习.tiff",
        );
        let sizes = tiff_page_sizes(p).expect("样本 TIFF 应可解析");
        assert!(!sizes.is_empty(), "应解析出页尺寸");
        assert!(tiff_sizes_valid(&sizes), "样本应满足尺寸规则");
        assert_eq!(sizes.first(), Some(&(878, 494)), "第一页应为讲解页 878x494");
        // 样本应包含 878 宽问题页与 <878 答案页
        assert!(sizes.iter().any(|&(w, _)| w == 878 && w > 0));
        assert!(sizes.iter().any(|&(w, _)| w < 878), "应存在答案页（宽<878）");
    }

    #[test]
    fn import_sample_dir_structure() {
        // 真实课件根目录遍历：版本 → 年级 → 学期 → 章节（递归） → 文件
        let res = import_courseware_dir(r"D:\新版课件\高中物理".into()).expect("导入应成功");
        assert!(
            res.versions.iter().any(|v| v.version == "1通用版"),
            "第一层应遍历出版本「1通用版」，实际: {}",
            res.versions.iter().map(|v| v.version.clone()).collect::<Vec<_>>().join(",")
        );
        let ver = res
            .versions
            .iter()
            .find(|v| v.version == "1通用版")
            .expect("1通用版");
        assert!(
            ver.grades.iter().any(|g| g.grade == "1高一"),
            "第二层应遍历出年级「1高一」"
        );
        let grd = ver.grades.iter().find(|g| g.grade == "1高一").expect("1高一");
        assert!(
            grd.semesters.iter().any(|s| s.semester == "1_暑期"),
            "第三层应遍历出学期「1_暑期」, 实际: {}",
            grd.semesters.iter().map(|s| s.semester.clone()).collect::<Vec<_>>().join(",")
        );
        let sem = grd
            .semesters
            .iter()
            .find(|s| s.semester == "1_暑期")
            .expect("1_暑期");
        // 章节文件夹应排最前（目录在前）
        let names: Vec<&str> = sem.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names[0], "1_衔接", "章节文件夹应排最前，实际: {names:?}");
        // 递归检查节点树中应能找到「力与运动的复习」文件夹与 TIFF 文件
        fn find_name(nodes: &[ImportedNode], target: &str) -> bool {
            nodes.iter().any(|n| {
                n.name.contains(target)
                    || n.children
                        .as_ref()
                        .is_some_and(|c| find_name(c, target))
            })
        }
        assert!(find_name(&sem.nodes, "力与运动的复习"), "节点树应含「力与运动的复习」");
        // TIFF 文件节点应带真实文件路径（供课堂页加载）
        fn find_tiff_path(nodes: &[ImportedNode]) -> Option<String> {
            for n in nodes {
                if n.kind == "tiff" && !n.path.is_empty() {
                    return Some(n.path.clone());
                }
                if let Some(c) = &n.children {
                    if let Some(p) = find_tiff_path(c) {
                        return Some(p);
                    }
                }
            }
            None
        }
        let p = find_tiff_path(&sem.nodes).expect("应找到 TIFF 文件节点");
        assert!(p.contains("力与运动的复习"), "TIFF 路径应指向样本: {p}");
    }
}

/// 取窗口的 Win32 HWND
#[cfg(target_os = "windows")]
fn window_hwnd(win: &tauri::WebviewWindow) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = win.window_handle() else { return None };
    let RawWindowHandle::Win32(h) = handle.as_raw() else { return None };
    Some(windows::Win32::Foundation::HWND(
        h.hwnd.get() as *mut core::ffi::c_void,
    ))
}

/// 将窗口抬升到 Z 序顶部（不抢焦点）：用于课堂窗口激活时把黑板窗口提到课堂之上
#[cfg(target_os = "windows")]
fn raise_window_no_focus(win: &tauri::WebviewWindow) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };
    let Some(hwnd) = window_hwnd(win) else { return };
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// 把 target 窗口插到 anchor 窗口之上（不抬升 anchor 的 owner 组，不抢焦点）：
/// 用于课堂弹窗（课堂子窗口）显示在黑板之上，同时课堂窗口保持原位（黑板仍在课堂之前）
#[cfg(target_os = "windows")]
fn raise_above_window(target: &tauri::WebviewWindow, anchor: &tauri::WebviewWindow) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };
    let (Some(t), Some(a)) = (window_hwnd(target), window_hwnd(anchor)) else { return };
    unsafe {
        let _ = SetWindowPos(t, a, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// 前端兜底：答案窗口等课堂弹窗创建后主动抬升到黑板之上（不抢焦点）
#[cfg(target_os = "windows")]
#[tauri::command]
fn raise_window(app: tauri::AppHandle, label: String) {
    if let Some(w) = app.get_webview_window(&label) {
        raise_window_no_focus(&w);
    }
}


#[cfg(not(target_os = "windows"))]
#[tauri::command]
fn raise_window(_app: tauri::AppHandle, _label: String) {}
/// 前端兜底：把 target 窗口插到 anchor 窗口之上（不抬升 owner 组）
#[cfg(target_os = "windows")]
#[tauri::command]
fn raise_above(app: tauri::AppHandle, target: String, anchor: String) {
    if let (Some(t), Some(a)) = (
        app.get_webview_window(&target),
        app.get_webview_window(&anchor),
    ) {
        raise_above_window(&t, &a);
    }
}


#[cfg(not(target_os = "windows"))]
#[tauri::command]
fn raise_above(_app: tauri::AppHandle, _target: String, _anchor: String) {}
/// 向黑板窗口分发事件：绕过前端 emitTo（owned 子窗口偶发收不到），由 Rust 端直接 emit_to
#[tauri::command]
fn board_emit(app: tauri::AppHandle, event: String, payload: Option<serde_json::Value>) {
    if let Some(w) = app.get_webview_window("blackboard-canvas") {
        let _ = w.emit(event.as_str(), payload);
    }
}

/// 「选择课件文件」原生对话框：owner 绑定到指定窗口（添加课件弹窗）。
/// 对话框作为 addcw 窗口的模态子窗口，只影响 addcw/课堂窗口链，黑板窗口不受任何影响。
/// 使用回调式 pick_file（非阻塞），不卡 UI 线程。
#[tauri::command]
async fn pick_courseware_dialog(
    app: tauri::AppHandle,
    parent: String,
) -> Result<Option<String>, String> {
    let win = app
        .get_webview_window(&parent)
        .ok_or_else(|| "找不到添加课件窗口".to_string())?;
    let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
    app.dialog()
        .file()
        .set_parent(&win)
        .set_title("选择课件文件")
        .add_filter(
            "课件文件",
            &[
                "ppt",
                "pptx",
                "doc",
                "docx",
                "pdf",
                "png",
                "jpg",
                "jpeg",
                "tiff",
                "tif",
                "gif",
                "webp",
                "mp4",
                "webm",
                "mov",
                "avi",
                "mkv",
                "flv",
                "wmv",
                "m4v",
                "mp3",
                "wav",
                "m4a",
                "flac",
                "ogg",
                "aac",
                "wma",
                "html",
                "htm",
            ],
        )
        .pick_file(move |p| {
            let _ = tx.send(p.map(|p| match p {
                tauri_plugin_dialog::FilePath::Path(p) => p.to_string_lossy().into_owned(),
                tauri_plugin_dialog::FilePath::Url(u) => u.to_string(),
            }));
        });
    match rx.recv() {
        Ok(v) => Ok(v),
        Err(e) => Err(format!("选择课件文件失败：{e}")),
    }
}

/// 刷新指定窗口页面（Rust 端 eval，不重建窗口）：答案窗口复用刷新显示
#[tauri::command]
fn reload_webview(app: tauri::AppHandle, label: String) -> Result<(), String> {
    let w = app
        .get_webview_window(&label)
        .ok_or_else(|| "窗口不存在".to_string())?;
    w.eval("location.reload()").map_err(|e| e.to_string())
}

/// 打开指定窗口的 WebView2 调试工具（开发者工具）
#[tauri::command]
fn open_devtools(app: tauri::AppHandle, label: String) {
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.open_devtools();
    }
}

/// 关闭指定窗口（答案窗口右上角关闭按钮用；Rust 端直接关闭，不依赖前端 __TAURI__ 注入）
#[tauri::command]
fn close_webview(app: tauri::AppHandle, label: String) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(&label) {
        w.close().map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

/// 开始拖动指定窗口（无标题栏窗口移动；Rust 端 start_dragging）
#[tauri::command]
fn start_window_drag(app: tauri::AppHandle, label: String) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(&label) {
        w.start_dragging().map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

/// 把前端拿到的文件字节落到临时文件，返回绝对路径。
/// macOS 上用 HTML input 选文件（原生对话框在部分 Mac 上回调不触发会导致界面卡住），
/// input 只能拿到 File 对象、没有路径，而 PPT/Word 转换需要真实路径，所以先落盘再转换。
#[tauri::command]
fn save_temp_for_convert(name: String, bytes: Vec<u8>) -> Result<String, String> {
    let dir = std::env::temp_dir().join("shangkeya_cw_in");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = dir.join(format!("{}_{}", std::process::id(), safe));
    std::fs::write(&path, bytes).map_err(|e| format!("写入临时文件失败: {e}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 缺少文档转换器时的安装引导：用系统原生消息框提示。
/// 页面内的 Dialog 会渲染在课堂窗口里，而课堂窗口在 macOS 上被其子窗口（黑板 /
/// 添加课件弹窗）覆盖，用户完全看不到；原生消息框一定在最前面，点了才消失。
#[tauri::command]
async fn show_converter_guide(app: tauri::AppHandle, platform: String) -> Result<bool, String> {
    use tauri_plugin_dialog::{MessageDialogButtons, MessageDialogKind};
    let content = if platform == "macos" {
        "添加 PPT / Word 课件需要先把文档转成 PDF，但本机没有找到可用的转换器。\n\n\
         办法一：安装免费的 LibreOffice，装好后重启上课鸭再添加（点下面的按钮直接下载安装包）；\n\
         办法二：用 Keynote / PowerPoint / WPS 把课件另存为 PDF，再直接添加 PDF。"
    } else {
        "添加 PPT / Word 课件需要先把文档转成 PDF，但本机没有找到可用的转换器。\n\n\
         办法一：安装 WPS 或 Office，或免费的 LibreOffice，装好后重启上课鸭再添加（点下面的按钮直接下载安装包）；\n\
         办法二：先用 WPS / Office 把课件另存为 PDF，再直接添加 PDF。"
    };
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    app.dialog()
        .message(content)
        .title("未找到可用的文档转换器")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "立即下载 LibreOffice".to_string(),
            "关闭".to_string(),
        ))
        .show(move |open| {
            let _ = tx.send(open);
        });
    let open = rx.recv().unwrap_or(false);
    if open {
        // 优先给安装包直链（浏览器点开即开始下载），拿不到版本号再退回官方下载页
        let url = converter_direct_download_url()
            .unwrap_or_else(|| "https://www.libreoffice.org/download/download-libreoffice/".to_string());
        let _ = open_external(url);
    }
    Ok(open)
}

/// 给前端「直接下载」按钮用：返回当前平台对应的安装包直链。
#[tauri::command]
async fn converter_download_url() -> Result<String, String> {
    converter_direct_download_url().ok_or_else(|| "未能获取最新版安装包地址".to_string())
}

/// 用系统自带 curl 抓文本（Windows 10 / macOS 都自带，不必引入第三方 TLS 库）。
fn curl_text(url: &str, timeout_secs: u32) -> Option<String> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "-L",
        "--max-time",
        &timeout_secs.to_string(),
        url,
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    hide_console(&mut cmd);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// 用 curl HEAD 判断直链是否可取（-L 跟随镜像重定向，取最终状态码）。
fn curl_head_ok(url: &str, timeout_secs: u32) -> bool {
    #[cfg(target_os = "windows")]
    const DEV_NULL: &str = "NUL";
    #[cfg(not(target_os = "windows"))]
    const DEV_NULL: &str = "/dev/null";
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "-L",
        "-I",
        "-o",
        DEV_NULL,
        "-w",
        "%{http_code}",
        "--max-time",
        &timeout_secs.to_string(),
        url,
    ])
    .stderr(Stdio::null());
    hide_console(&mut cmd);
    let out = match cmd.output() {
        Ok(o) => o,
        Err(_) => return false,
    };
    if !out.status.success() {
        return false;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u16>()
        .map(|c| (200..400).contains(&c))
        .unwrap_or(false)
}

/// 抓 LibreOffice 官方 stable 目录，取其中最新的 x.y.z 版本号。
fn latest_libreoffice_version() -> Option<String> {
    let body = curl_text("https://download.documentfoundation.org/libreoffice/stable/", 8)?;
    let mut best: Option<((u32, u32, u32), String)> = None;
    for chunk in body.split('"') {
        let t = chunk.trim().trim_end_matches('/');
        let parts: Vec<&str> = t.split('.').collect();
        if parts.len() != 3
            || parts
                .iter()
                .any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let (Ok(a), Ok(b), Ok(c)) = (
            parts[0].parse::<u32>(),
            parts[1].parse::<u32>(),
            parts[2].parse::<u32>(),
        ) else {
            continue;
        };
        let key = (a, b, c);
        if best.as_ref().map(|(k, _)| key > *k).unwrap_or(true) {
            best = Some((key, t.to_string()));
        }
    }
    best.map(|(_, v)| v)
}

/// 拼出当前平台/架构对应的 LibreOffice 安装包直链（点开即下载）。
fn converter_direct_download_url() -> Option<String> {
    let ver = latest_libreoffice_version()?;
    #[cfg(target_os = "macos")]
    let url = if std::env::consts::ARCH == "aarch64" {
        format!("https://download.documentfoundation.org/libreoffice/stable/{ver}/mac/aarch64/LibreOffice_{ver}_MacOS_aarch64.dmg")
    } else {
        format!("https://download.documentfoundation.org/libreoffice/stable/{ver}/mac/x86_64/LibreOffice_{ver}_MacOS_x86-64.dmg")
    };
    #[cfg(target_os = "windows")]
    let url = format!("https://download.documentfoundation.org/libreoffice/stable/{ver}/win/x86_64/LibreOffice_{ver}_Win_x86-64.msi");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let url = return None;
    // 用 HEAD 确认文件确实存在（版本号读对了但文件名变动时退回官网页面）
    if curl_head_ok(&url, 8) {
        Some(url)
    } else {
        None
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .setup(|app| {
            // 主窗口启动兜底：上次若以最小化/隐藏状态关闭，重新打开时强制取消最小化并显示到前台
            // （避免启动后窗口不可见、任务栏只剩图标的现象）
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
            // 调试：dev 构建启动后自动打开主窗口开发者工具（仅调试期；正式 release 不触发）
            if cfg!(debug_assertions) {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.open_devtools();
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            let label = window.label();
            // 显示层级规则（自 v2 起）：课堂窗口为普通窗口；黑板窗口是课堂的子窗口（owned），
            // 由 Windows 原生保证永远显示在课堂窗口上方；课堂弹窗（答案/添加课件/清空确认）
            // 是黑板窗口的子窗口，永远显示在黑板窗口上方（不被黑板遮挡）。
            // 不再需要任何手动 Z 序/置顶/守护代码。
            //
            // 课堂窗口销毁 → 同步关闭黑板、答案窗口、添加课件弹窗与清空确认弹窗
            // （owned 子窗口会随父窗口自动关闭，此处为双保险，不阻塞课堂窗口关闭流程）
            if let tauri::WindowEvent::Destroyed = event {
                if label.starts_with("classroom-") {
                    let app = window.app_handle();
                    if let Some(bw) = app.get_webview_window("blackboard-canvas") {
                        let _ = bw.close();
                    }
                    let labels: Vec<String> = app
                        .webview_windows()
                        .values()
                        .filter(|w| {
                            w.label().starts_with("answer-")
                                || w.label().starts_with("addcw-")
                                || w.label().starts_with("confirm-")
                                || w.label().starts_with("convguide-")
                        })
                        .map(|w| w.label().to_string())
                        .collect();
                    for l in labels {
                        if let Some(w) = app.get_webview_window(&l) {
                            let _ = w.close();
                        }
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            detect_ppt_converters,
            convert_ppt_to_pdf,
            open_external,
            scan_courseware_tree,
            remove_import_cache,
            read_courseware_file,
            import_courseware_dir,
            raise_window,
            raise_above,
            pick_courseware_dialog,
            save_temp_for_convert,
            show_converter_guide,
            converter_download_url,
            reload_webview,
            open_devtools,
            close_webview,
            start_window_drag,
            board_emit,
            fetch_url_text,
            download_and_install
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
