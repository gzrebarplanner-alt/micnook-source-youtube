//! MicNook 的「網址」匯入來源（protocol 1）：YouTube、B 站以外的網址（SoundCloud、Niconico、直接的 mp3／mp4 連結…），
//! 用 yt-dlp 讀資訊、下載。App 把「其他來源都不認得的網址」交給它（source.json 的 urlHosts 是 "*"）。
//! - 歌曲來源寫成 web:u<網址的 base64url>：網址跟著編號走，線上包廂的其他人、別台電腦都能用同一個編號匯入（只接受公開連結）。
//!   網址太長（編號會超過 MAX_REF 字）就寫成 web:h<SHA-256 前 16 碼>，網址只記在這台的 web-urls.json（別人沒辦法準備）
//! - 先拿掉 utm_*、fbclid 這類追蹤參數（編號短一點，也少帶一點跟歌無關的東西）
//! - 有加密、訂閱保護的音樂平台（網易雲、QQ 音樂、Spotify…）一律不處理：破解有法律風險（App 也會先擋）
//! - 錯誤分得比較細（web_login、web_blocked…），App 照代碼翻成五種語言的白話；這裡的訊息只是備用（中文／英文）

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use source_youtube::{Ctx, Fail, R, Site, classify, fetch, parse, ytdlp};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn main() {
    source_youtube::serve(SITE, "any-kareokie-source-web", |ctx, op, args| match op {
        "meta" => meta(ctx, args),
        "audio" => audio(ctx, args),
        "video" => video(ctx, args),
        op => Err(Fail("unsupported", format!("unsupported op: {op}"))),
    });
}

const SITE: Site = Site { zh: "這個網站", en: "the site", classify: Some(classify_web) };

/// 有加密、訂閱保護的音樂平台（網域或它的子網域）
const BLOCKED: &[&str] = &[
    "music.163.com", "163cn.tv", "y.qq.com", "kugou.com", "kuwo.cn", "music.migu.cn", "spotify.com", "spotify.link", "music.apple.com", "itunes.apple.com",
    "kkbox.com", "tidal.com", "deezer.com", "joox.com", "music.line.me", "music.amazon.com", "music.amazon.co.jp", "music.youtube.com",
];

fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = host.split(':').next()?.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

pub fn blocked(url: &str) -> bool {
    let Some(h) = host_of(url) else { return false };
    BLOCKED.iter().any(|b| h == *b || h.ends_with(&format!(".{b}")))
}

/// 編號最長幾個字（線上包廂的佇列收 200 字以內；歌曲資料夾名稱也不要太長）
const MAX_REF: usize = 128;
/// 跟歌無關的追蹤參數
const TRACKING: &[&str] = &["fbclid", "gclid", "igshid", "igsh", "si", "mc_cid", "mc_eid", "spm"];

/// 去掉 # 後面的部分與追蹤參數；其他參數照原樣（網站自己的參數可能就是影片編號）
pub fn clean_url(url: &str) -> String {
    let u = url.trim();
    let u = u.split('#').next().unwrap_or(u);
    let Some((base, query)) = u.split_once('?') else { return u.to_string() };
    let keep: Vec<&str> = query
        .split('&')
        .filter(|kv| {
            let k = kv.split('=').next().unwrap_or("").to_ascii_lowercase();
            !k.is_empty() && !k.starts_with("utm_") && !TRACKING.contains(&k.as_str())
        })
        .collect();
    if keep.is_empty() { base.to_string() } else { format!("{base}?{}", keep.join("&")) }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
fn b64url(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}
fn unb64url(s: &str) -> Option<Vec<u8>> {
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = Vec::new();
    for ch in s.bytes() {
        let v = B64.iter().position(|&b| b == ch)? as u32;
        bits = bits << 6 | v;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n & 0xff) as u8);
        }
    }
    Some(out)
}

/// 網址 → 歌曲來源編號：web:u<網址>；太長就 web:h<雜湊>（只有這台查得到）
pub fn ref_of(url: &str) -> String {
    let u = clean_url(url);
    let r = format!("web:u{}", b64url(u.as_bytes()));
    if r.len() <= MAX_REF {
        return r;
    }
    let h = Sha256::digest(u.as_bytes());
    format!("web:h{}", h.iter().take(8).map(|b| format!("{b:02x}")).collect::<String>())
}

fn urls_file(data: &Path) -> PathBuf {
    data.join("web-urls.json")
}
fn load_urls(data: &Path) -> BTreeMap<String, String> {
    std::fs::read(urls_file(data)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}
fn remember(data: &Path, r: &str, url: &str) {
    let mut m = load_urls(data);
    if m.get(r).map(String::as_str) == Some(url) {
        return;
    }
    m.insert(r.to_string(), url.to_string());
    let _ = std::fs::create_dir_all(data);
    let _ = std::fs::write(urls_file(data), serde_json::to_vec_pretty(&m).unwrap_or_default());
}

/// input／ref → 網址：web:u 直接解開；web:h（和 1.0.0 之前寫成 web:<雜湊> 的）查 web-urls.json；網址照原樣
fn url_of(ctx: &Ctx, input: &str) -> R<String> {
    let input = input.trim();
    if let Some(enc) = input.strip_prefix("web:u") {
        let url = unb64url(enc).and_then(|b| String::from_utf8(b).ok()).filter(|u| u.starts_with("http://") || u.starts_with("https://"));
        let url = url.ok_or_else(|| Fail("not_found", ctx.t("這首的網址壞掉了，請重新貼一次", "The link for this song is broken. Please paste it again.")))?;
        return if blocked(&url) { Err(drm(ctx)) } else { Ok(url) };
    }
    if input.starts_with("web:") {
        return load_urls(&ctx.data).get(input).cloned().ok_or_else(|| Fail("not_found", ctx.t("這首的網址只記在原本匯入的那台電腦，請在這台重新貼一次", "This song's link is only saved on the computer that imported it. Paste it again here.")));
    }
    if !(input.starts_with("http://") || input.starts_with("https://")) {
        return Err(Fail("web_no_media", ctx.t("這不是網址", "This isn't a link")));
    }
    if blocked(input) {
        return Err(drm(ctx));
    }
    Ok(input.to_string())
}

fn drm(ctx: &Ctx) -> Fail {
    Fail("web_drm", ctx.t("這個平台的歌有加密保護，MicNook 不能匯入", "Songs on this platform are encrypted, so MicNook can't import them"))
}

/// yt-dlp 的錯誤 → 網址來源的白話代碼（App 照代碼翻譯）；認不出的交給共用的分類
pub fn classify_web(ctx: &Ctx, err: &str) -> Fail {
    let e = err.to_lowercase();
    let f = |code: &'static str, zh: &str, en: &str| Fail(code, ctx.t(zh, en));
    if e.contains("unsupported url") || e.contains("no video formats found") || (e.contains("no media links found") && !e.contains("geo")) {
        f("web_no_media", "這個網頁裡找不到影片或音樂", "We couldn't find a video or song on this page")
    } else if e.contains("logged-in") || e.contains("log in") || e.contains("login") || e.contains("--cookies") || e.contains("account credentials") || e.contains("sign in") {
        f("web_login", "這個網站要登入才能看，MicNook 沒辦法替你登入", "This site needs you to sign in, and MicNook can't sign in for you")
    } else if e.contains("cloudflare") || e.contains("anti-bot") || e.contains("impersonat") || e.contains("http error 403") {
        f("web_blocked", "這個網站擋掉了自動下載", "This site blocks automatic downloads")
    } else if e.contains("geo") || e.contains("not available in your country") || e.contains("region") {
        f("web_region", "這個內容在你所在的地區不能播放", "This isn't available where you are")
    } else if e.contains("drm") {
        drm(ctx)
    } else if e.contains("premium") || e.contains("subscri") || e.contains("purchase") || e.contains("paid") || e.contains("members only") || e.contains("membership") {
        f("web_paid", "這是付費或會員限定的內容，MicNook 不能匯入", "This is paid or members-only content, so MicNook can't import it")
    } else if e.contains("is live") || e.contains("live event") || e.contains("livestream") {
        f("web_live", "直播沒辦法匯入，等它結束、有重播再試", "Live streams can't be imported. Try again once there's a replay")
    } else {
        classify(ctx, err)
    }
}

fn meta(ctx: &Ctx, a: &Value) -> R<Value> {
    let url = url_of(ctx, a["input"].as_str().unwrap_or(""))?;
    let o = ytdlp(ctx, &["-J", "--no-playlist", "--playlist-items", "1", "--no-warnings", &url])?;
    let mut j = parse(ctx, &o)?;
    // 播放清單、合輯：只用第一首（整份清單之後再做）
    let playlist = j["_type"].as_str() == Some("playlist");
    if playlist {
        j = j["entries"].as_array().and_then(|e| e.first()).cloned().ok_or_else(|| Fail("web_no_media", ctx.t("這個清單是空的", "This playlist is empty")))?;
    }
    if j["is_live"].as_bool().unwrap_or(false) || j["live_status"].as_str() == Some("is_live") {
        return Err(Fail("web_live", ctx.t("直播沒辦法匯入，等它結束、有重播再試", "Live streams can't be imported. Try again once there's a replay")));
    }
    let s = |k: &str| j[k].as_str().filter(|x| !x.is_empty()).map(str::to_string);
    // 清單裡的那一首有自己的網址就用它（下次直接抓那一首）
    let page = if playlist { s("webpage_url").or_else(|| s("url")).unwrap_or(url.clone()) } else { url.clone() };
    let r = ref_of(&page);
    // web:h 的網址只記在這台
    if r.starts_with("web:h") {
        remember(&ctx.data, &r, &clean_url(&page));
    }
    let title = s("track").or_else(|| s("title")).unwrap_or_else(|| file_title(&page));
    Ok(json!({
        "ref": r,
        "title": s("title").unwrap_or(title),
        "uploader": s("uploader").or_else(|| s("channel")).or_else(|| host_of(&page)).unwrap_or_default(),
        "track": s("track"),
        "artist": s("artist").or_else(|| s("creator")),
        "duration": j["duration"].as_f64().unwrap_or(0.0),
        "thumbnail": s("thumbnail"),
        "url": page,
        "playlistFirst": playlist,
    }))
}

/// 直接的檔案連結沒有標題：用檔名（去掉副檔名、%20 這類編碼）
fn file_title(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = name.rsplit_once('.').map(|(a, _)| a).unwrap_or(name);
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&name[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' || bytes[i] == b'_' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).trim().to_string()
}

fn audio(ctx: &Ctx, a: &Value) -> R<Value> {
    let url = url_of(ctx, a["ref"].as_str().unwrap_or(""))?;
    let dir = PathBuf::from(a["dir"].as_str().unwrap_or("."));
    // 直接的音檔、影片連結也是這條：bestaudio 沒有就拿整個檔案（ffmpeg 會解出聲音）
    let p = fetch(ctx, &dir, "source", &["-f", "bestaudio/best", "--no-playlist"], &url)?;
    Ok(json!({ "path": p }))
}

fn video(ctx: &Ctx, a: &Value) -> R<Value> {
    let url = url_of(ctx, a["ref"].as_str().unwrap_or(""))?;
    let dir = PathBuf::from(a["dir"].as_str().unwrap_or("."));
    let h = a["maxHeight"].as_u64().unwrap_or(720);
    // H.264 優先（Android 只播得了 mp4；電腦版也比較穩），沒有就照解析度挑
    let f = format!("bv*[height<={h}][vcodec^=avc]/bv*[height<={h}]/bv*");
    let p = fetch(ctx, &dir, "video", &["-f", &f, "--no-playlist"], &url)?;
    Ok(json!({ "path": p }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 擋下名單含子網域() {
        assert!(blocked("https://music.163.com/#/song?id=186016"));
        assert!(blocked("https://y.qq.com/n/ryqq/songDetail/x"));
        assert!(blocked("https://www.kugou.com/song/#hash=x"));
        assert!(blocked("https://open.spotify.com/track/x"));
        assert!(blocked("https://MUSIC.apple.com/tw/album/x"));
        assert!(blocked("https://music.youtube.com/watch?v=x"));
        assert!(!blocked("https://soundcloud.com/forss/flickermood"));
        assert!(!blocked("https://www.nicovideo.jp/watch/sm9"));
        assert!(!blocked("https://example.com/a.mp3"));
        // 名字剛好結尾一樣的別的網域不算
        assert!(!blocked("https://notkugou.com/x"));
    }

    #[test]
    fn 編號帶著網址_去掉井號與追蹤參數() {
        let a = ref_of("https://soundcloud.com/forss/flickermood");
        assert!(a.starts_with("web:u"));
        assert_eq!(a, ref_of("https://soundcloud.com/forss/flickermood#t=0:30"));
        assert_eq!(a, ref_of("https://soundcloud.com/forss/flickermood?utm_source=x&si=abc"));
        assert_ne!(a, ref_of("https://soundcloud.com/forss/other"));
        // 解回同一個網址（任何一台都能用這個編號匯入）
        let c = ctx();
        assert_eq!(url_of(&c, &a).ok().as_deref(), Some("https://soundcloud.com/forss/flickermood"));
        let b = ref_of("https://www.nicovideo.jp/watch/sm9?ref=x&from=30");
        assert_eq!(url_of(&c, &b).ok().as_deref(), Some("https://www.nicovideo.jp/watch/sm9?ref=x&from=30"));
        // 編號只用英數、- 與 _（歌曲資料夾名稱不用換字）
        assert!(a[5..].chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'));
    }

    #[test]
    fn 太長的網址用雜湊_只有這台查得到() {
        let long = format!("https://example.com/a.mp3?token={}", "x".repeat(200));
        let r = ref_of(&long);
        assert!(r.starts_with("web:h") && r.len() == 5 + 16);
        assert!(r.len() <= MAX_REF);
        assert!(ref_of("https://example.com/a.mp3").len() <= MAX_REF);
    }

    #[test]
    fn base64url_來回() {
        for s in ["", "a", "ab", "abc", "abcd", "https://例子.tw/歌?x=1"] {
            assert_eq!(unb64url(&b64url(s.as_bytes())).as_deref(), Some(s.as_bytes()));
        }
        // 解開的網址在擋下名單上：一樣擋
        let r = format!("web:u{}", b64url(b"https://music.163.com/song?id=1"));
        assert_eq!(url_of(&ctx(), &r).err().map(|f| f.0), Some("web_drm"));
    }

    #[test]
    fn 檔名當標題() {
        assert_eq!(file_title("https://x.com/music/My%20Song_live.mp3?token=1"), "My Song live");
        assert_eq!(file_title("https://www.soundhelix.com/examples/mp3/SoundHelix-Song-1.mp3"), "SoundHelix-Song-1");
    }

    fn ctx() -> Ctx {
        Ctx::for_test(true, SITE)
    }

    #[test]
    fn 錯誤分類() {
        let c = ctx();
        let code = |s: &str| classify_web(&c, s).0;
        assert_eq!(code("ERROR: Unsupported URL: https://example.com/"), "web_no_media");
        assert_eq!(code("ERROR: [vimeo] 76979871: The web client only works when logged-in. Use --cookies"), "web_login");
        assert_eq!(code("ERROR: [generic] Got HTTP Error 403 caused by Cloudflare anti-bot challenge"), "web_blocked");
        assert_eq!(code("ERROR: [netease:song] 186016: No media links found; possibly due to geo restriction"), "web_region");
        assert_eq!(code("ERROR: This video is DRM protected"), "web_drm");
        assert_eq!(code("ERROR: This content requires a premium subscription"), "web_paid");
        assert_eq!(code("ERROR: [twitch:stream] x: The channel is live"), "web_live");
        assert_eq!(code("ERROR: Unable to download webpage: <urlopen error [Errno 11001] getaddrinfo failed>"), "network");
    }

    #[test]
    fn 網址對照存在資料夾() {
        let dir = std::env::temp_dir().join(format!("srcweb-test-{}", std::process::id()));
        let r = ref_of("https://a.example/x.mp3");
        remember(&dir, &r, "https://a.example/x.mp3");
        assert_eq!(load_urls(&dir).get(&r).map(String::as_str), Some("https://a.example/x.mp3"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
