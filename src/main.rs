//! MicNook 的 YouTube 匯入來源（protocol 1，規格見 MicNook 的 docs/sources.md）。
//! 共用的部分（yt-dlp 下載、更新、執行、錯誤分類）在 lib.rs，B 站來源也用同一套。

use serde_json::{Value, json};
use source_youtube::{Ctx, Fail, R, Site, fetch, parse, ytdlp};
use std::path::PathBuf;

fn main() {
    source_youtube::serve(Site { zh: "YouTube", en: "YouTube", classify: None }, "any-kareokie-source-youtube", |ctx, op, args| match op {
        "search" => search(ctx, args),
        "meta" => meta(ctx, args),
        "playlist" => playlist(ctx, args),
        "audio" => audio(ctx, args),
        "video" => video(ctx, args),
        op => Err(Fail("unsupported", format!("unsupported op: {op}"))),
    });
}

// ---------------------------------------------------------------- 動作

/// "yt:XXXX" → 網址；網址照原樣
fn url_of(input: &str) -> String {
    match input.strip_prefix("yt:") {
        Some(id) => format!("https://www.youtube.com/watch?v={id}"),
        None => input.to_string(),
    }
}

fn search(ctx: &Ctx, a: &Value) -> R<Value> {
    let query = a["query"].as_str().unwrap_or("").trim();
    let offset = a["offset"].as_u64().unwrap_or(0) as usize;
    let limit = a["limit"].as_u64().unwrap_or(12).clamp(1, 50) as usize;
    if query.is_empty() {
        return Ok(json!({ "hits": [], "more": false }));
    }
    let items = format!("{}:{}", offset + 1, offset + limit);
    let o = ytdlp(ctx, &["-J", "--flat-playlist", "--no-warnings", "--playlist-items", &items, &format!("ytsearch{}:{query}", offset + limit)])?;
    let j = parse(ctx, &o)?;
    let entries = j["entries"].as_array().cloned().unwrap_or_default();
    let more = entries.len() >= limit;
    // 直播、預告不列
    let hits: Vec<Value> = entries
        .iter()
        .filter(|e| e["live_status"].as_str().map(|s| s == "not_live" || s == "was_live").unwrap_or(true))
        .filter_map(|e| {
            let id = e["id"].as_str()?;
            Some(json!({
                "ref": format!("yt:{id}"),
                "title": e["title"].as_str().unwrap_or_default(),
                "channel": e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or_default(),
                "duration": e["duration"].as_f64().unwrap_or(0.0),
                "url": format!("https://www.youtube.com/watch?v={id}"),
                "thumbnail": format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"),
            }))
        })
        .collect();
    Ok(json!({ "hits": hits, "more": more }))
}

/// 播放清單網址裡的歌；私人、已刪除的影片與直播不列。
/// 1.0.13 起分批讀：offset（從 0 算）、limit（一次幾首，預設 200、最多 500），回 more（後面還有）、paged（看得懂 offset 的新版來源）。
/// 舊版 App 不帶 offset、limit：跟以前一樣只拿前 200 首
const PLAYLIST_PAGE: usize = 200;
const PLAYLIST_PAGE_MAX: usize = 500;
/// YouTube 自動產生的合輯（list=RD…，「合輯」「Mix」）會一直接下去：只給前面這幾首
const MIX_MAX: usize = 50;

fn list_id(url: &str) -> &str {
    url.split(['?', '&', '#']).find_map(|kv| kv.strip_prefix("list=")).unwrap_or("")
}

/// 是不是 YouTube 自動產生的合輯（播放清單 id 是 RD 開頭）
fn is_mix(url: &str) -> bool {
    list_id(url).starts_with("RD")
}

/// 合輯的「playlist?list=RD…」頁 YouTube 不給看（This playlist type is unviewable）：
/// 「RD＋影片 id」的合輯改成從那支影片開始的網址才讀得到
fn mix_url(url: &str) -> String {
    let id = list_id(url);
    match id.strip_prefix("RD") {
        Some(v) if !url.contains("v=") && v.len() == 11 => format!("https://www.youtube.com/watch?v={v}&list={id}"),
        _ => url.to_string(),
    }
}

fn playlist(ctx: &Ctx, a: &Value) -> R<Value> {
    let url = a["input"].as_str().unwrap_or("").trim().to_string();
    let mix = is_mix(&url);
    let offset = a["offset"].as_u64().unwrap_or(0) as usize;
    let mut limit = a["limit"].as_u64().map(|n| n as usize).unwrap_or(PLAYLIST_PAGE).clamp(1, PLAYLIST_PAGE_MAX);
    if mix {
        if offset >= MIX_MAX {
            return Ok(json!({ "title": "", "hits": [], "total": MIX_MAX, "more": false, "paged": true, "mix": true }));
        }
        limit = limit.min(MIX_MAX - offset);
    }
    let items = format!("{}:{}", offset + 1, offset + limit);
    let url = if mix { mix_url(&url) } else { url };
    let o = ytdlp(ctx, &["-J", "--flat-playlist", "--yes-playlist", "--no-warnings", "--playlist-items", &items, &url])?;
    let j = parse(ctx, &o)?;
    if j["_type"].as_str() != Some("playlist") {
        return Err(Fail("not_found", ctx.t("這不是播放清單", "This isn't a playlist")));
    }
    let entries = j["entries"].as_array().cloned().unwrap_or_default();
    let hits: Vec<Value> = entries
        .iter()
        .filter(|e| e["live_status"].as_str().map(|s| s == "not_live" || s == "was_live").unwrap_or(true))
        .filter(|e| e["availability"].as_str().map(|s| s != "private" && s != "needs_auth").unwrap_or(true))
        .filter_map(|e| {
            let id = e["id"].as_str()?;
            let title = e["title"].as_str().unwrap_or_default();
            // 已刪除、私人影片：yt-dlp 只給「[Deleted video]」「[Private video]」這種標題、沒有長度
            if title.starts_with('[') && title.ends_with(']') && e["duration"].is_null() {
                return None;
            }
            Some(json!({
                "ref": format!("yt:{id}"),
                "title": title,
                "channel": e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or_default(),
                "duration": e["duration"].as_f64().unwrap_or(0.0),
                "url": format!("https://www.youtube.com/watch?v={id}"),
                "thumbnail": format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"),
            }))
        })
        .collect();
    // 合輯沒有固定首數：當成就是前 MIX_MAX 首
    let total = if mix { MIX_MAX as u64 } else { j["playlist_count"].as_u64().unwrap_or((offset + entries.len()) as u64) };
    // 這批拿滿了、後面還有（不知道總數時當作還有）
    let more = !mix && entries.len() >= limit && j["playlist_count"].as_u64().is_none_or(|n| offset + entries.len() < n as usize);
    Ok(json!({ "title": j["title"].as_str().unwrap_or_default(), "hits": hits, "total": total, "more": more, "paged": true, "mix": mix }))
}

/// 頻道頁、播放清單頁（不是一支影片）：/@名字、/channel/、/c/、/user/、/playlist（沒有 v=）。先擋，不叫 yt-dlp 去讀整個頻道
fn not_a_video(url: &str) -> bool {
    let Some(rest) = url.split_once("://").map(|(_, r)| r) else { return false };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if !host.to_ascii_lowercase().ends_with("youtube.com") {
        return false;
    }
    let path = path.split('#').next().unwrap_or(path);
    let (p, query) = path.split_once('?').unwrap_or((path, ""));
    let has_v = query.split('&').any(|kv| kv.starts_with("v="));
    !has_v && (p.starts_with('@') || p.starts_with("channel/") || p.starts_with("c/") || p.starts_with("user/") || p == "playlist" || p.is_empty())
}

fn meta(ctx: &Ctx, a: &Value) -> R<Value> {
    let url = url_of(a["input"].as_str().unwrap_or(""));
    if not_a_video(&url) {
        return Err(not_video(ctx));
    }
    let o = ytdlp(ctx, &["-J", "--no-playlist", "--no-warnings", &url])?;
    let j = parse(ctx, &o)?;
    // 頻道頁、播放清單頁（沒有 v=）：不是一支影片
    if j["_type"].as_str() == Some("playlist") {
        return Err(not_video(ctx));
    }
    if j["is_live"].as_bool().unwrap_or(false) {
        return Err(Fail("live", ctx.t("直播無法匯入", "Live streams can't be imported")));
    }
    let s = |k: &str| j[k].as_str().map(str::to_string);
    let id = s("id").ok_or_else(|| Fail("not_found", ctx.t("沒有影片 id", "No video id")))?;
    Ok(json!({
        "ref": format!("yt:{id}"),
        "title": s("title").unwrap_or_default(),
        "uploader": s("channel").or_else(|| s("uploader")).unwrap_or_default(),
        "track": s("track"),
        "artist": s("artist").or_else(|| s("creator")),
        "duration": j["duration"].as_f64().unwrap_or(0.0),
        "thumbnail": s("thumbnail"),
        "url": s("webpage_url").unwrap_or(url),
    }))
}

fn not_video(ctx: &Ctx) -> Fail {
    Fail("not_video", ctx.t("這是頻道或播放清單的網址，不是一支影片。請打開要唱的那支影片，再複製它的網址", "This is a channel or playlist link, not a single video. Open the video you want, then copy its link."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 頻道頁_播放清單頁不是一支影片() {
        assert!(not_a_video("https://www.youtube.com/@YouTube"));
        assert!(not_a_video("https://www.youtube.com/@YouTube/videos"));
        assert!(not_a_video("https://www.youtube.com/channel/UCxxxx"));
        assert!(not_a_video("https://www.youtube.com/playlist?list=PLxxxx"));
        assert!(not_a_video("https://www.youtube.com/"));
        assert!(!not_a_video("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(!not_a_video("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PLxxxx"));
        assert!(!not_a_video("https://youtu.be/dQw4w9WgXcQ"));
        assert!(!not_a_video("https://www.youtube.com/shorts/abcdefghijk"));
        assert!(!not_a_video("yt:dQw4w9WgXcQ"));
    }

    #[test]
    fn 自動合輯認得出來() {
        assert!(is_mix("https://www.youtube.com/watch?v=abc&list=RDabc&start_radio=1"));
        assert!(is_mix("https://www.youtube.com/playlist?list=RDCLAK5uy_k"));
        assert!(!is_mix("https://www.youtube.com/playlist?list=PLxxxx"));
        assert!(!is_mix("https://www.youtube.com/playlist?list=OLAK5uy_x"));
        assert_eq!(mix_url("https://www.youtube.com/playlist?list=RDdQw4w9WgXcQ"), "https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=RDdQw4w9WgXcQ");
        assert_eq!(mix_url("https://www.youtube.com/playlist?list=RDCLAK5uy_k"), "https://www.youtube.com/playlist?list=RDCLAK5uy_k");
    }
}

/// 最高位元率的音訊（不重新編碼）
fn audio(ctx: &Ctx, a: &Value) -> R<Value> {
    source_youtube::audio(ctx, a, &url_of(a["ref"].as_str().unwrap_or("")))
}

/// 不含聲音的影片：maxHeight 以下最高的解析度，同解析度挑檔案最小的（通常是 AV1，其次 VP9、H.264）
fn video(ctx: &Ctx, a: &Value) -> R<Value> {
    let dir = PathBuf::from(a["dir"].as_str().unwrap_or("."));
    let h = a["maxHeight"].as_u64().unwrap_or(720);
    let (f, s) = (format!("bv*[height<={h}]/bv*"), format!("res:{h},+size,+br"));
    let p = fetch(ctx, &dir, "video", &["-f", &f, "-S", &s], &url_of(a["ref"].as_str().unwrap_or("")))?;
    Ok(json!({ "path": p }))
}
