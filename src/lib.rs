//! MicNook 匯入來源（protocol 1，規格見 MicNook 的 docs/sources.md）共用的部分：YouTube 與 B 站兩個來源都靠 yt-dlp。
//! 從標準輸入讀一行請求，交給各來源的動作；進度與結果一行一個 JSON 寫到標準輸出。
//! yt-dlp 第一次用時下載到 App 給的 dataDir，之後每 3 天更新一次。
//! 官方下載點（GitHub、python.org）連不上時改用鏡像（中國等地方連不上 GitHub）：
//! Python 用 npmmirror 的同一個檔、yt-dlp 用 PyPI 鏡像的 wheel 組成同樣的 zipapp，都核對 SHA-256。

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime};

/// yt-dlp：Mac 是官方的單一執行檔 yt-dlp_macos（Universal，Apple 晶片也能跑）。
/// Windows 與 Android 用 Python 原始碼的 zipapp（yt-dlp），交給 Python 執行（command）：
/// Windows 以前用 yt-dlp.exe，它沒有程式碼簽章，Windows 11 的「智慧型應用程式控制」會擋（os error 4551，MicNook 回報 d497aa48），
/// 改用 python.org 的 embeddable Python（Python Software Foundation 簽章）來跑；zipapp 不是執行檔，不受它管
#[cfg(any(windows, target_os = "android"))]
const YTDLP: &str = "yt-dlp";
/// Windows 的 Python：固定版本，下載後核對 SHA-256（2026-11-09 從 python.org 下載、檔案都有 PSF 的有效簽章）。
/// 第二個是 npmmirror 的鏡像（同一個檔，SHA-256 一樣）
#[cfg(windows)]
const PYTHON_ZIPS: &[&str] = &[
    "https://www.python.org/ftp/python/3.14.10/python-3.14.10-embed-amd64.zip",
    "https://registry.npmmirror.com/-/binary/python/3.14.10/python-3.14.10-embed-amd64.zip",
];
#[cfg(windows)]
const PYTHON_SHA256: &str = "90905e64a840557d8c1bc4f5b74db3d7ee85e3ffb217611cac1c7813acea4159";
#[cfg(not(any(windows, target_os = "android")))]
const YTDLP: &str = "yt-dlp_macos";
/// GitHub 連不上時，從這些 PyPI 鏡像拿 yt-dlp 的 wheel（清華、阿里雲）
#[cfg(any(windows, target_os = "android"))]
const PYPI_INDEXES: &[&str] = &["https://pypi.tuna.tsinghua.edu.cn/simple/yt-dlp/", "https://mirrors.aliyun.com/pypi/simple/yt-dlp/"];
const UPDATE_EVERY: Duration = Duration::from_secs(3 * 24 * 3600);

/// 測試用：設了 MICNOOK_SOURCE_MIRROR_ONLY=1 就跳過官方下載點，直接用鏡像（模擬連不上 GitHub、python.org）
fn mirror_only() -> bool {
    std::env::var("MICNOOK_SOURCE_MIRROR_ONLY").is_ok_and(|v| v == "1")
}

/// 哪個網站（錯誤訊息用）
#[derive(Clone, Copy)]
pub struct Site {
    pub zh: &'static str,
    pub en: &'static str,
    /// 這個網站自己的錯誤分類（網址來源分得比較細）；None 用共用的 classify
    pub classify: Option<fn(&Ctx, &str) -> Fail>,
}

pub struct Ctx {
    pub data: PathBuf,
    pub ffmpeg: Option<String>,
    pub zh: bool,
    pub site: Site,
}

/// 錯誤：代碼＋給使用者看的訊息
pub struct Fail(pub &'static str, pub String);
pub type R<T> = Result<T, Fail>;

pub fn out(v: Value) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

/// 讀一行請求、做 setup 或交給 act（op 與 args），把結果或錯誤寫出去。tmp：沒給 dataDir 時用的暫存資料夾名稱
pub fn serve(site: Site, tmp: &str, act: impl Fn(&Ctx, &str, &Value) -> R<Value>) {
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    let req: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
    let locale = req["locale"].as_str().unwrap_or("zh-TW").to_string();
    let ctx = Ctx {
        // 沒給資料夾（直接手動執行時）就放暫存資料夾，不要放在目前的資料夾
        data: req["dataDir"].as_str().filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join(tmp)),
        ffmpeg: req["ffmpeg"].as_str().map(str::to_string),
        zh: locale.starts_with("zh"),
        site,
    };
    let op = req["op"].as_str().unwrap_or("");
    let r = if op == "setup" { setup(&ctx).map(|_| json!({})) } else { act(&ctx, op, &req["args"]) };
    match r {
        Ok(v) => out(json!({ "result": v })),
        Err(Fail(code, message)) => out(json!({ "error": { "code": code, "message": message } })),
    }
}

impl Ctx {
    pub fn t(&self, zh: &str, en: &str) -> String {
        if self.zh { zh.into() } else { en.into() }
    }
    /// 網站名稱
    pub fn s(&self) -> &'static str {
        if self.zh { self.site.zh } else { self.site.en }
    }
    fn ytdlp(&self) -> PathBuf {
        self.data.join(YTDLP)
    }
    /// yt-dlp 的錯誤 → 代碼＋訊息（網站自己的分類優先）
    pub fn fail(&self, err: &str) -> Fail {
        match self.site.classify {
            Some(f) => f(self, err),
            None => classify(self, err),
        }
    }
    /// 測試用
    pub fn for_test(zh: bool, site: Site) -> Ctx {
        Ctx { data: PathBuf::new(), ffmpeg: None, zh, site }
    }
}

// ---------------------------------------------------------------- yt-dlp 本身

/// 沒有 yt-dlp 就下載；有的話超過 3 天沒更新就更新（失敗不影響這次使用）
fn setup(ctx: &Ctx) -> R<()> {
    let exe = ctx.ytdlp();
    let stamp = ctx.data.join("updated-at");
    #[cfg(windows)]
    if !python_of(&exe).is_file() {
        std::fs::create_dir_all(&ctx.data).map_err(|e| Fail("setup_failed", e.to_string()))?;
        download_python(ctx, &exe.with_file_name("python"))?;
        // 1.0.7 以前的 yt-dlp.exe 用不到了
        let _ = std::fs::remove_file(ctx.data.join("yt-dlp.exe"));
    }
    if !exe.is_file() {
        std::fs::create_dir_all(&ctx.data).map_err(|e| Fail("setup_failed", e.to_string()))?;
        download_ytdlp(ctx, &exe)?;
        touch(&stamp);
        return Ok(());
    }
    let old = std::fs::metadata(&stamp).and_then(|m| m.modified()).map(|t| SystemTime::now().duration_since(t).unwrap_or_default() > UPDATE_EVERY).unwrap_or(true);
    if old {
        out(json!({ "progress": 0.0, "message": ctx.t("更新 yt-dlp…", "Updating yt-dlp…") }));
        let updated = run(&exe, &["-U"]).map(|o| o.status.success()).unwrap_or(false);
        // 自己更新失敗（連不上 GitHub、或是從鏡像組的版本不能自己更新）：改從鏡像拿最新版
        #[cfg(any(windows, target_os = "android"))]
        if !updated {
            let tmp = exe.with_extension("update");
            if ytdlp_from_pypi(ctx, &tmp).is_ok() {
                let _ = std::fs::rename(&tmp, &exe);
            }
            let _ = std::fs::remove_file(&tmp);
        }
        #[cfg(not(any(windows, target_os = "android")))]
        let _ = updated;
        touch(&stamp);
    }
    Ok(())
}

/// 記下「剛更新過」：寫進現在的時間。以前寫空字串，檔案本來就是空的時 Windows 不改修改時間，
/// 超過 3 天之後每次開 App 第一次用都要等一次更新
fn touch(stamp: &Path) {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let _ = std::fs::write(stamp, now.to_string());
    if let Ok(f) = std::fs::File::options().write(true).open(stamp) {
        let _ = f.set_modified(SystemTime::now());
    }
}

fn download_ytdlp(ctx: &Ctx, exe: &Path) -> R<()> {
    let fail = |e: String| Fail("setup_failed", format!("{}{e}", ctx.t("下載 yt-dlp 失敗：", "Couldn't download yt-dlp: ")));
    let tmp = exe.with_extension("download");
    let official = if mirror_only() { Err("mirror only".to_string()) } else { download(ctx, &format!("https://github.com/yt-dlp/yt-dlp/releases/latest/download/{YTDLP}"), &tmp, "yt-dlp") };
    // GitHub 連不上：Windows、Android 改從 PyPI 鏡像組一份（Mac 的是單一執行檔，只有 GitHub 有）
    #[cfg(any(windows, target_os = "android"))]
    let official = official.or_else(|e| ytdlp_from_pypi(ctx, &tmp).map_err(|e2| format!("{e}；{e2}")));
    official.map_err(fail)?;
    // Mac：下載下來沒有執行權限
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| fail(e.to_string()))?;
    }
    std::fs::rename(&tmp, exe).map_err(|e| fail(e.to_string()))
}

/// PyPI 索引頁（simple）裡 yt-dlp 的 wheel：(版本, 網址, sha256)；只看正式版（版本只有數字與點）
pub fn wheels_in_index(index_url: &str, html: &str) -> Vec<(String, String, String)> {
    html.split("href=\"")
        .skip(1)
        .filter_map(|rest| {
            let href = rest.split('"').next()?.replace("&amp;", "&");
            let (link, frag) = href.split_once('#')?;
            let sha = frag.strip_prefix("sha256=")?.to_string();
            let file = link.rsplit('/').next()?;
            let ver = file.strip_prefix("yt_dlp-")?.strip_suffix("-py3-none-any.whl")?;
            (ver.chars().all(|c| c.is_ascii_digit() || c == '.') && sha.len() == 64).then(|| (ver.to_string(), join_url(index_url, link), sha.to_lowercase()))
        })
        .collect()
}

/// 版本字串比大小（2025.12.8 > 2025.9.30）
pub fn version_key(v: &str) -> Vec<u64> {
    v.split('.').map(|x| x.parse().unwrap_or(0)).collect()
}

/// 相對網址接到索引頁網址上（處理 ../）
pub fn join_url(base: &str, rel: &str) -> String {
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return rel.to_string();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("https", base));
    let host = rest.split('/').next().unwrap_or("");
    if let Some(abs) = rel.strip_prefix('/') {
        return format!("{scheme}://{host}/{abs}");
    }
    // 基底的資料夾部分（最後一個 / 之前）
    let mut parts: Vec<&str> = rest[host.len()..].split('/').filter(|s| !s.is_empty()).collect();
    if !base.ends_with('/') {
        parts.pop();
    }
    for seg in rel.split('/') {
        match seg {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            s => parts.push(s),
        }
    }
    format!("{scheme}://{host}/{}", parts.join("/"))
}

/// wheel（zip）→ 跟官方一樣能用 Python 直接執行的 zipapp：內容照抄（不要 .dist-info），加上 __main__.py
#[cfg(any(windows, target_os = "android", test))]
pub fn wheel_to_zipapp(wheel: &[u8]) -> Result<Vec<u8>, String> {
    let mut src = zip::ZipArchive::new(std::io::Cursor::new(wheel)).map_err(|e| e.to_string())?;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut dst = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut has_pkg = false;
        for i in 0..src.len() {
            let mut f = src.by_index(i).map_err(|e| e.to_string())?;
            let name = f.name().to_string();
            if f.is_dir() || name.split('/').next().is_some_and(|top| top.ends_with(".dist-info")) {
                continue;
            }
            has_pkg |= name.starts_with("yt_dlp/");
            let mut data = Vec::new();
            f.read_to_end(&mut data).map_err(|e| e.to_string())?;
            dst.start_file(name, opts).map_err(|e| e.to_string())?;
            dst.write_all(&data).map_err(|e| e.to_string())?;
        }
        if !has_pkg {
            return Err("wheel 裡沒有 yt_dlp".into());
        }
        dst.start_file("__main__.py", opts).map_err(|e| e.to_string())?;
        dst.write_all(b"import yt_dlp\nyt_dlp.main()\n").map_err(|e| e.to_string())?;
        dst.finish().map_err(|e| e.to_string())?;
    }
    Ok(buf.into_inner())
}

/// 從 PyPI 鏡像拿最新的 yt-dlp wheel、核對 SHA-256、組成 zipapp 寫到 dest
#[cfg(any(windows, target_os = "android"))]
fn ytdlp_from_pypi(ctx: &Ctx, dest: &Path) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let mut last = String::from("no mirror");
    for index in PYPI_INDEXES {
        let r = (|| -> Result<(), String> {
            let html = agent().get(*index).call().map_err(|e| e.to_string())?.body_mut().with_config().limit(8 << 20).read_to_string().map_err(|e| e.to_string())?;
            let (_, url, sha) = wheels_in_index(index, &html).into_iter().max_by(|a, b| version_key(&a.0).cmp(&version_key(&b.0))).ok_or("索引裡沒有 yt-dlp")?;
            let whl = dest.with_extension("whl");
            download(ctx, &url, &whl, "yt-dlp")?;
            let bytes = std::fs::read(&whl).map_err(|e| e.to_string());
            let _ = std::fs::remove_file(&whl);
            let bytes = bytes?;
            let hash: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
            if hash != sha {
                return Err(ctx.t("檔案檢查碼不符", "checksum mismatch"));
            }
            std::fs::write(dest, wheel_to_zipapp(&bytes)?).map_err(|e| e.to_string())
        })();
        match r {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Windows：yt-dlp 旁邊的 python 資料夾裡的 python.exe
#[cfg(windows)]
fn python_of(ytdlp: &Path) -> PathBuf {
    ytdlp.with_file_name("python").join("python.exe")
}

/// Windows：下載 embeddable Python、核對 SHA-256、解開到 dir（先解到暫存資料夾，好了才改名，中斷不會留下半套）。
/// python.org 連不上就換鏡像
#[cfg(windows)]
fn download_python(ctx: &Ctx, dir: &Path) -> R<()> {
    use sha2::{Digest, Sha256};
    let fail = |e: String| Fail("setup_failed", format!("{}{e}", ctx.t("下載 Python 失敗：", "Couldn't download Python: ")));
    let zip_path = dir.with_extension("zip.download");
    let mut bytes = None;
    let mut last = String::new();
    for url in PYTHON_ZIPS.iter().skip(usize::from(mirror_only())) {
        if let Err(e) = download(ctx, url, &zip_path, "Python") {
            last = e;
            continue;
        }
        let b = std::fs::read(&zip_path).map_err(|e| fail(e.to_string()))?;
        let _ = std::fs::remove_file(&zip_path);
        let hash: String = Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect();
        if hash == PYTHON_SHA256 {
            bytes = Some(b);
            break;
        }
        last = ctx.t("檔案檢查碼不符", "checksum mismatch");
    }
    let bytes = bytes.ok_or_else(|| fail(last))?;
    let tmp = dir.with_extension("tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    zip::ZipArchive::new(std::io::Cursor::new(bytes)).and_then(|mut z| z.extract(&tmp)).map_err(|e| fail(e.to_string()))?;
    let _ = std::fs::remove_dir_all(dir);
    std::fs::rename(&tmp, dir).map_err(|e| fail(e.to_string()))
}

/// 連線 10 秒、等回應 20 秒就放棄（換下一個下載點，不要讓連不上 GitHub 的人等很久）；下載本身不限時間
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(10))).timeout_recv_response(Some(Duration::from_secs(20))).build().into()
}

/// 下載到 dest，一邊印進度（「下載 <label> N%」）
fn download(ctx: &Ctx, url: &str, dest: &Path, label: &str) -> Result<(), String> {
    let resp = agent().get(url).call().map_err(|e| e.to_string())?;
    let total: f64 = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|s| s.parse().ok()).unwrap_or(18e6);
    let mut body = resp.into_body();
    let mut reader = body.as_reader();
    let mut file = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 1 << 16];
    let (mut got, mut last) = (0usize, 0.0f64);
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        got += n;
        let p = (got as f64 / total).min(1.0);
        if p - last >= 0.05 {
            last = p;
            out(json!({ "progress": p, "message": format!("{} {label} {:.0}%", ctx.t("下載", "Downloading"), p * 100.0) }));
        }
    }
    Ok(())
}

/// Windows：Python 跑 yt-dlp 的 zipapp（見 YTDLP）
#[cfg(windows)]
fn command(exe: &Path, args: &[&str]) -> Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new(python_of(exe));
    cmd.arg(exe);
    // yt-dlp 是 Python 程式：強制 UTF-8，否則中日文標題在 Windows 上會變亂碼
    cmd.args(args).env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    cmd.creation_flags(0x0800_0000);
    cmd
}

#[cfg(not(any(windows, target_os = "android")))]
fn command(exe: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(exe);
    cmd.args(args).env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    cmd
}

/// Android：App（MicNook 的 pyrt.rs）用環境變數給 Python 的位置（MICNOOK_PYTHON，其他 Python 要的環境變數也設好了）
/// 與 yt-dlp 解 YouTube JS 驗證用的執行環境（MICNOOK_JS_RUNTIME，例如 quickjs:/路徑）
#[cfg(target_os = "android")]
fn command(exe: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(std::env::var_os("MICNOOK_PYTHON").unwrap_or_else(|| "python3".into()));
    cmd.arg(exe);
    if let Ok(js) = std::env::var("MICNOOK_JS_RUNTIME") {
        cmd.args(["--no-js-runtimes", "--js-runtimes", &js]);
    }
    cmd.args(args).env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    cmd
}

fn run(exe: &Path, args: &[&str]) -> std::io::Result<Output> {
    command(exe, args).output()
}

/// 開不了 yt-dlp（或 Python）：被 Windows 的應用程式控制擋下（os error 4551）時說清楚，其他照原樣
fn spawn_fail(ctx: &Ctx, e: std::io::Error) -> Fail {
    if e.raw_os_error() == Some(4551) {
        return Fail("blocked", ctx.t("Windows 的安全設定（智慧型應用程式控制）擋下了下載程式", "Windows security settings (Smart App Control) blocked the downloader"));
    }
    Fail("setup_failed", e.to_string())
}

/// 跑 yt-dlp；失敗時把 stderr 翻成錯誤代碼
pub fn ytdlp(ctx: &Ctx, args: &[&str]) -> R<Output> {
    let o = run(&ctx.ytdlp(), args).map_err(|e| spawn_fail(ctx, e))?;
    if o.status.success() {
        return Ok(o);
    }
    Err(ctx.fail(&String::from_utf8_lossy(&o.stderr)))
}

pub fn classify(ctx: &Ctx, err: &str) -> Fail {
    let e = err.to_lowercase();
    let tail = err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or(err.lines().last().unwrap_or("")).trim().to_string();
    let s = ctx.s();
    eprintln!("{err}");
    // HTTP 錯誤碼先看：「unable to download … HTTP Error 416」不是網路斷了
    let http = e.split("http error ").nth(1).and_then(|s| s.get(..3)).and_then(|s| s.parse::<u16>().ok());
    if let Some(status) = http {
        return match status {
            403 | 412 | 429 => Fail("network", ctx.t(&format!("{s} 暫時不讓下載，等幾分鐘再試一次"), &format!("{s} is temporarily refusing downloads. Try again in a few minutes."))),
            416 => Fail("internal", ctx.t("下載的暫存檔對不上，請再匯入一次", "A leftover partial download got in the way. Please import again.")),
            500..=599 => Fail("network", ctx.t(&format!("{s} 暫時有問題，等一下再試"), &format!("{s} is having trouble right now. Try again shortly."))),
            404 | 410 => Fail("not_found", ctx.t("找不到這支影片（可能已刪除或設為私人）", "This video isn't available (it may have been removed or made private)")),
            _ => Fail("internal", tail),
        };
    }
    // 「Sign in to confirm you're not a bot」：YouTube 把這個網路當成機器人，跟影片無關（以前被說成影片有觀看限制，MicNook 0.1.37 的回報）。
    // 撇號可能是彎的、或被解碼成亂碼，只比 not a bot
    if e.contains("not a bot") {
        return Fail("network", ctx.t(&format!("{s} 暫時把你的網路當成機器人，不讓下載。請過一陣子再試，或換個網路（例如關掉 VPN、改用手機熱點）"), &format!("{s} is treating your network as a bot right now. Try again later, or switch networks (for example, turn off your VPN).")));
    }
    // 下面這些代碼新版 App 照代碼翻成五種語言的白話（App 的 locales/errors.ts err.v_<代碼>）；這裡的中文、英文給舊版 App 顯示。
    // 順序有關係：私人影片的訊息有「sign in」、地區限制的有「video unavailable」，要先比
    if e.contains("truncated") || e.contains("incomplete youtube id") || e.contains("unsupported url") {
        // 影片代碼少了幾碼（複製時沒選到整段）：2026-12-16 回報 bf312f1a 直接顯示 yt-dlp 的英文
        Fail("bad_url", ctx.t(&format!("網址好像少了一段。請在 {s} 按「分享」→「複製連結」，再貼一次完整的網址"), &format!("This link looks cut off. On {s}, tap Share → Copy link, then paste the full link again.")))
    } else if e.contains("is live") || e.contains("live event") {
        Fail("live", ctx.t("直播無法匯入，等直播結束、有重播後再試", "Live streams can't be imported. Try again after it ends and a replay is up."))
    } else if e.contains("private video") || e.contains("is private") {
        Fail("private", ctx.t("這是私人影片，只有上傳的人看得到，MicNook 沒辦法匯入。請換一支公開的影片", "This is a private video that only the uploader can see. Please pick a public video."))
    } else if e.contains("members-only") || e.contains("join this channel") || e.contains("members only") {
        Fail("members_only", ctx.t("這支影片只有頻道會員看得到，MicNook 沒辦法匯入。請換一支公開的影片", "This video is for channel members only. Please pick a public video."))
    } else if e.contains("premium") || e.contains("大会员") || e.contains("付费") || e.contains("充电") {
        // B 站：大會員、付費、充電專屬
        Fail("unavailable", ctx.t("這支影片要付費會員才能看", "This video is for paying members only"))
    } else if e.contains("your age") || e.contains("age-restricted") || e.contains("age restricted") || e.contains("inappropriate for some users") {
        Fail("age_restricted", ctx.t("這支影片有年齡限制，要登入才能看，MicNook 沒辦法替你登入。請換一支沒有年齡限制的影片", "This video is age-restricted and needs you to sign in, which MicNook can't do for you. Please pick another video."))
    } else if e.contains("in your country") || e.contains("geo") || e.contains("region") || e.contains("country") {
        Fail("region_locked", ctx.t("這支影片在你所在的地區不能播放。請換一支影片", "This video isn't available where you are. Please pick another video."))
    } else if e.contains("video unavailable") || e.contains("is unavailable") || e.contains("not available") || e.contains("removed") || e.contains("does not exist") || e.contains("terminated") {
        Fail("not_found", ctx.t("找不到這支影片，可能已經刪除了。請確認網址，或換一支影片", "This video isn't available. It may have been removed. Check the link or pick another video."))
    } else if e.contains("sign in") {
        Fail("unavailable", ctx.t("這支影片要登入才能看，MicNook 沒辦法替你登入。請換一支影片", "This video needs you to sign in, which MicNook can't do for you. Please pick another video."))
    } else if e.contains("unable to download") || e.contains("timed out") || e.contains("connection") || e.contains("getaddrinfo") {
        Fail("network", ctx.t(&format!("連不上 {s}，請確認網路"), &format!("Couldn't reach {s}. Check your connection.")))
    } else {
        Fail("internal", tail)
    }
}

pub fn parse(ctx: &Ctx, o: &Output) -> R<Value> {
    serde_json::from_slice(&o.stdout).map_err(|_| Fail("internal", ctx.t("yt-dlp 的回應不是 JSON", "yt-dlp returned something unexpected")))
}

// ---------------------------------------------------------------- 下載

/// 下載到 dir，一邊把 yt-dlp 的進度轉成 progress 行；回傳下載好的檔案（檔名開頭 stem）
pub fn fetch(ctx: &Ctx, dir: &Path, stem: &str, format: &[&str], url: &str) -> R<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|e| Fail("internal", e.to_string()))?;
    let template = dir.join(format!("{stem}.%(ext)s"));
    let template = template.to_string_lossy();
    let mut args: Vec<&str> = format.to_vec();
    // --no-continue：資料夾裡有上次留下的同名檔（--no-part 直接寫進正式檔名）也從頭下載，不續傳（續傳會遇到 416）
    args.extend(["--no-playlist", "--no-warnings", "--no-part", "--no-continue", "--newline", "--progress-template", "download:%(progress._percent_str)s", "-o", &template]);
    if let Some(f) = &ctx.ffmpeg {
        args.extend(["--ffmpeg-location", f]);
    }
    args.push(url);
    let mut child = command(&ctx.ytdlp(), &args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| spawn_fail(ctx, e))?;
    let mut stderr = child.stderr.take().unwrap();
    let errs = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    progress_lines(child.stdout.take().unwrap(), |p| out(json!({ "progress": p })));
    let status = child.wait().map_err(|e| Fail("internal", e.to_string()))?;
    let err = errs.join().unwrap_or_default();
    if !status.success() {
        return Err(ctx.fail(&err));
    }
    std::fs::read_dir(dir)
        .map_err(|e| Fail("internal", e.to_string()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.is_file() && p.file_stem().map(|s| s == stem).unwrap_or(false))
        .ok_or_else(|| Fail("internal", ctx.t("yt-dlp 沒有產生檔案", "yt-dlp didn't produce a file")))
}

/// 讀 yt-dlp 的標準輸出直到結束，進度行（--progress-template 的「N.N%」）換成 0～1 交給 f。
/// 一定要讀到底、不能因為某一行不是 UTF-8 就停：yt-dlp.exe 不理 PYTHONUTF8，「[download] Destination: 路徑」
/// 用系統碼頁印（中文 Windows 是 cp950）。以前用 lines() 遇到就停止讀取、管線關掉，yt-dlp 下一次印進度就
/// 「Unable to download …: [Errno 22] Invalid argument」，資料位置含中文的人匯入一律失敗、還被說成連不上 YouTube（0.1.36 的回報）
pub fn progress_lines(r: impl Read, mut f: impl FnMut(f64)) {
    let mut r = BufReader::new(r);
    let mut buf = Vec::new();
    while r.read_until(b'\n', &mut buf).map(|n| n > 0).unwrap_or(false) {
        if let Ok(p) = String::from_utf8_lossy(&buf).trim().trim_end_matches('%').trim().parse::<f64>() {
            f((p / 100.0).clamp(0.0, 1.0));
        }
        buf.clear();
    }
}

/// 最高位元率的音訊（不重新編碼）
pub fn audio(ctx: &Ctx, a: &Value, url: &str) -> R<Value> {
    let dir = PathBuf::from(a["dir"].as_str().unwrap_or("."));
    let p = fetch(ctx, &dir, "source", &["-f", "bestaudio/best"], url)?;
    Ok(json!({ "path": p }))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const YT: Site = Site { zh: "YouTube", en: "YouTube", classify: None };

    fn code(err: &str) -> &'static str {
        classify(&Ctx { data: PathBuf::new(), ffmpeg: None, zh: true, site: YT }, err).0
    }

    #[test]
    fn 進度_遇到不是_utf8_的行也讀到底() {
        // 「資料」的 cp950：b8 ea ae c6（yt-dlp.exe 在中文 Windows 印 Destination 的實際內容）
        // 進度行是 --progress-template 印的「  N.N%」；最後一行可能沒有換行
        let s = b"  0.0%\n[download] Destination: C:\\\xb8\xea\xae\xc6\\source.webm\n 55.5%\n100.0%";
        let mut got = vec![];
        progress_lines(&s[..], |p| got.push(p));
        assert_eq!(got, vec![0.0, 0.555, 1.0]);
    }

    #[test]
    fn 錯誤分類() {
        // 續傳殘檔：不是網路問題（2026-10-29 被說成「連不上 YouTube」）
        assert_eq!(code("ERROR: unable to download video data: HTTP Error 416: Requested range not satisfiable"), "internal");
        // YouTube 暫時擋下載：等一下再試會好，算 network
        assert_eq!(code("ERROR: unable to download video data: HTTP Error 403: Forbidden"), "network");
        assert_eq!(code("ERROR: Unable to download webpage: HTTP Error 429: Too Many Requests"), "network");
        // 「webpage」裡有 age，不能當成年齡限制
        assert_eq!(code("ERROR: Unable to download webpage: <urlopen error [Errno 11001] getaddrinfo failed>"), "network");
        assert_eq!(code("ERROR: [youtube] abc: Read timed out."), "network");
        assert_eq!(code("ERROR: [youtube] abc: Sign in to confirm your age. This video may be inappropriate for some users."), "age_restricted");
        // YouTube 把網路當成機器人：不是影片的觀看限制
        assert_eq!(code("ERROR: [youtube] abc: Sign in to confirm you\u{2019}re not a bot. Use --cookies-from-browser or --cookies for the authentication."), "network");
        assert_eq!(code("ERROR: [youtube] abc: Sign in to confirm you\u{fffd}\u{fffd}re not a bot."), "network");
        assert_eq!(code("ERROR: [youtube] abc: Video unavailable"), "not_found");
        assert_eq!(code("ERROR: [youtube] abc: This live event will begin in 3 hours."), "live");
    }

    #[test]
    fn 錯誤分類_看得懂的原因() {
        // 網址少了幾碼（2026-12-16 回報 bf312f1a）
        assert_eq!(code("ERROR: [youtube:truncated_id] dQw4w9Wg: Incomplete YouTube ID dQw4w9Wg. URL https://www.youtube.com/watch?v=dQw4w9Wg looks truncated."), "bad_url");
        assert_eq!(code("ERROR: Unsupported URL: https://www.youtube.com/watch?v=dQw4w9&feature=youtu.be"), "bad_url");
        assert_eq!(code("ERROR: [youtube] abc: Private video. Sign in if you've been granted access to this video"), "private");
        assert_eq!(code("ERROR: [youtube] abc: Join this channel to get access to members-only content like this video, and other exclusive perks."), "members_only");
        assert_eq!(code("ERROR: [youtube] abc: Video unavailable. The uploader has not made this video available in your country"), "region_locked");
        assert_eq!(code("ERROR: [youtube] abc: This video is not available in your country."), "region_locked");
        assert_eq!(code("ERROR: [youtube] abc: Video unavailable. This video has been removed by the uploader"), "not_found");
        assert_eq!(code("ERROR: [youtube] abc: This video is no longer available because the YouTube account associated with this video has been terminated."), "not_found");
        assert_eq!(code("ERROR: [youtube] aaaaaaaaaaa: This video is unavailable"), "not_found");
        // 訊息要說怎麼做（不是 yt-dlp 的英文原文）
        let f = classify(&Ctx { data: PathBuf::new(), ffmpeg: None, zh: true, site: YT }, "ERROR: [youtube:truncated_id] x: Incomplete YouTube ID x");
        assert!(f.1.contains("分享") && !f.1.contains("ERROR"));
    }

    #[test]
    fn b站的錯誤() {
        let bili = Ctx { data: PathBuf::new(), ffmpeg: None, zh: true, site: Site { zh: "B 站", en: "Bilibili", classify: None } };
        let f = classify(&bili, "ERROR: [BiliBili] BV1xx: HTTP Error 412: Precondition Failed");
        assert_eq!((f.0, f.1.contains("B 站")), ("network", true));
        assert_eq!(classify(&bili, "ERROR: [BiliBili] BV1xx: This video is only available for premium members").0, "unavailable");
        assert_eq!(classify(&bili, "ERROR: [BiliBili] BV1xx: The uploader has not made this video available in your country").0, "region_locked");
    }

    #[test]
    fn 記下更新時間會改到修改時間() {
        let p = std::env::temp_dir().join(format!("ak-stamp-{}", std::process::id()));
        std::fs::write(&p, "").unwrap();
        let old = SystemTime::now() - Duration::from_secs(5 * 24 * 3600);
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
        touch(&p);
        let m = std::fs::metadata(&p).unwrap().modified().unwrap();
        assert!(SystemTime::now().duration_since(m).unwrap() < Duration::from_secs(60));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn pypi_索引找最新正式版() {
        let idx = "https://pypi.tuna.tsinghua.edu.cn/simple/yt-dlp/";
        let html = r#"<a href="../../packages/aa/yt-dlp-2021.1.15.tar.gz#sha256=11">x</a>
<a href="../../packages/bb/cc/yt_dlp-2025.9.30-py3-none-any.whl#sha256=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" data-requires-python="&gt;=3.9">yt_dlp-2025.9.30-py3-none-any.whl</a>
<a href="../../packages/dd/ee/yt_dlp-2025.12.8-py3-none-any.whl#sha256=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb">x</a>
<a href="../../packages/ff/yt_dlp-2026.1.1.dev0-py3-none-any.whl#sha256=cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc">x</a>"#;
        let w = wheels_in_index(idx, html);
        assert_eq!(w.len(), 2);
        let best = w.into_iter().max_by(|a, b| version_key(&a.0).cmp(&version_key(&b.0))).unwrap();
        assert_eq!(best.0, "2025.12.8");
        assert_eq!(best.1, "https://pypi.tuna.tsinghua.edu.cn/packages/dd/ee/yt_dlp-2025.12.8-py3-none-any.whl");
        assert_eq!(best.2, "b".repeat(64));
    }

    #[test]
    fn 網址相對路徑() {
        assert_eq!(join_url("https://a.com/simple/yt-dlp/", "../../packages/x.whl"), "https://a.com/packages/x.whl");
        assert_eq!(join_url("https://a.com/simple/yt-dlp/", "/p/x.whl"), "https://a.com/p/x.whl");
        assert_eq!(join_url("https://a.com/simple/yt-dlp/", "https://b.com/x.whl"), "https://b.com/x.whl");
        assert_eq!(join_url("https://a.com/simple/index.html", "x.whl"), "https://a.com/simple/x.whl");
    }

    #[test]
    fn wheel_變成能執行的_zipapp() {
        let mut whl = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut whl);
            let o = zip::write::SimpleFileOptions::default();
            for (n, d) in [("yt_dlp/__init__.py", "def main(): pass\n"), ("yt_dlp/__main__.py", "x"), ("yt_dlp-2025.12.8.dist-info/METADATA", "m")] {
                z.start_file(n, o).unwrap();
                z.write_all(d.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        }
        let app = wheel_to_zipapp(&whl.into_inner()).unwrap();
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(app)).unwrap();
        let names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().to_string()).collect();
        assert_eq!(names, vec!["yt_dlp/__init__.py", "yt_dlp/__main__.py", "__main__.py"]);
        let mut m = String::new();
        z.by_name("__main__.py").unwrap().read_to_string(&mut m).unwrap();
        assert!(m.contains("yt_dlp.main()"));
        assert!(wheel_to_zipapp(b"not a zip").is_err());
    }
}
