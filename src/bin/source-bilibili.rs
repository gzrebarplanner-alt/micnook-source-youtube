//! MicNook 的 B 站（bilibili）匯入來源（protocol 1，規格見 MicNook 的 docs/sources.md）。
//! 搜尋直接問 B 站的搜尋 API（yt-dlp 的 bilisearch 只給編號、沒有標題）；讀影片資料、下載交給 yt-dlp（lib.rs，跟 YouTube 來源同一套）。
//! 不登入：音訊照常，畫面到 1080p；大會員、付費影片會說清楚不能匯入。

use serde_json::{Value, json};
use source_youtube::{Ctx, Fail, R, Site, fetch, parse, ytdlp};
use std::path::PathBuf;
use std::time::Duration;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

fn main() {
    source_youtube::serve(Site { zh: "B 站", en: "Bilibili", classify: None }, "micnook-source-bilibili", |ctx, op, args| match op {
        "search" => search(ctx, args),
        "meta" => meta(ctx, args),
        "audio" => audio(ctx, args),
        "video" => video(ctx, args),
        op => Err(Fail("unsupported", format!("unsupported op: {op}"))),
    });
}

/// "bili:BV1xx"、"bili:BV1xx_p2"（分 P）→ 網址；網址照原樣
fn url_of(input: &str) -> String {
    match input.strip_prefix("bili:") {
        Some(id) => match id.rsplit_once("_p").filter(|(_, p)| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            Some((bv, p)) if p != "1" => format!("https://www.bilibili.com/video/{bv}?p={p}"),
            Some((bv, _)) => format!("https://www.bilibili.com/video/{bv}"),
            None => format!("https://www.bilibili.com/video/{id}"),
        },
        None => input.to_string(),
    }
}

/// B 站圖片網址：「//i0.hdslb.com/…」補上 https，http 換成 https
fn https_pic(u: &str) -> String {
    if let Some(r) = u.strip_prefix("//") {
        format!("https://{r}")
    } else if let Some(r) = u.strip_prefix("http://") {
        format!("https://{r}")
    } else {
        u.to_string()
    }
}

/// 搜尋結果的標題：拿掉關鍵字標記 <em class="keyword">…</em>、還原 &amp; 這類字元
fn clean_title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", " ").replace("&amp;", "&").trim().to_string()
}

/// 「4:30」「17:4」（17 分 4 秒）「1:02:03」→ 秒
fn parse_duration(s: &str) -> f64 {
    s.split(':').map(|x| x.trim().parse::<f64>().unwrap_or(0.0)).fold(0.0, |acc, x| acc * 60.0 + x)
}

/// 搜尋 API 的一筆 → 搜尋結果（不是影片的：課堂、番劇…不列）
fn hit_of(r: &Value) -> Option<Value> {
    if r["type"].as_str() != Some("video") {
        return None;
    }
    let bv = r["bvid"].as_str().filter(|b| b.starts_with("BV"))?;
    Some(json!({
        "ref": format!("bili:{bv}"),
        "title": clean_title(r["title"].as_str().unwrap_or_default()),
        "channel": r["author"].as_str().unwrap_or_default(),
        "duration": parse_duration(r["duration"].as_str().unwrap_or_default()),
        "url": format!("https://www.bilibili.com/video/{bv}"),
        "thumbnail": https_pic(r["pic"].as_str().unwrap_or_default()),
    }))
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).build().into()
}

/// 搜尋 API 要的訪客 cookie（buvid3）：問一次存在 dataDir，之後沿用
fn buvid3(ctx: &Ctx) -> Option<String> {
    let path = ctx.data.join("buvid3");
    if let Some(v) = std::fs::read_to_string(&path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        return Some(v);
    }
    let v: Value = agent().get("https://api.bilibili.com/x/frontend/finger/spi").header("User-Agent", UA).call().ok()?.body_mut().read_json().ok()?;
    let b3 = v["data"]["b_3"].as_str()?.to_string();
    let _ = std::fs::create_dir_all(&ctx.data);
    let _ = std::fs::write(&path, &b3);
    Some(b3)
}

fn search(ctx: &Ctx, a: &Value) -> R<Value> {
    let query = a["query"].as_str().unwrap_or("").trim();
    let offset = a["offset"].as_u64().unwrap_or(0) as usize;
    let limit = a["limit"].as_u64().unwrap_or(12).clamp(1, 50) as usize;
    if query.is_empty() {
        return Ok(json!({ "hits": [], "more": false }));
    }
    let net = || Fail("network", ctx.t("連不上 B 站，請確認網路", "Couldn't reach Bilibili. Check your connection."));
    let cookie = buvid3(ctx).map(|b| format!("buvid3={b}")).unwrap_or_default();
    let page = offset / limit + 1;
    let mut resp = agent()
        .get("https://api.bilibili.com/x/web-interface/search/type")
        .query("search_type", "video")
        .query("keyword", query)
        .query("page", page.to_string())
        .query("page_size", limit.to_string())
        .header("User-Agent", UA)
        .header("Referer", "https://search.bilibili.com/")
        .header("Cookie", &cookie)
        .call()
        .map_err(|_| net())?;
    let status = resp.status().as_u16();
    let v: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
    let code = v["code"].as_i64().unwrap_or(-1);
    if status == 412 || code == -412 {
        // 風控：存的訪客 cookie 可能失效，下次重新拿
        let _ = std::fs::remove_file(ctx.data.join("buvid3"));
        return Err(Fail("network", ctx.t("B 站暫時不讓搜尋，等幾分鐘再試一次", "Bilibili is temporarily refusing searches. Try again in a few minutes.")));
    }
    if code != 0 {
        return Err(Fail("internal", format!("bilibili search: {} {}", code, v["message"].as_str().unwrap_or_default())));
    }
    Ok(hits_of(&v["data"], page))
}

/// 搜尋 API 的 data → { hits, more }
fn hits_of(data: &Value, page: usize) -> Value {
    let hits: Vec<Value> = data["result"].as_array().into_iter().flatten().filter_map(hit_of).collect();
    let pages = data["numPages"].as_u64().unwrap_or(0) as usize;
    json!({ "hits": hits, "more": page < pages && !hits.is_empty() })
}

fn meta(ctx: &Ctx, a: &Value) -> R<Value> {
    let url = url_of(a["input"].as_str().unwrap_or(""));
    let o = ytdlp(ctx, &["-J", "--no-playlist", "--no-warnings", &url])?;
    let j = parse(ctx, &o)?;
    meta_of(ctx, &j, url)
}

fn meta_of(ctx: &Ctx, j: &Value, url: String) -> R<Value> {
    if j["is_live"].as_bool().unwrap_or(false) || j["live_status"].as_str() == Some("is_live") {
        return Err(Fail("live", ctx.t("直播無法匯入", "Live streams can't be imported")));
    }
    let s = |k: &str| j[k].as_str().map(str::to_string);
    let id = s("id").filter(|i| i.starts_with("BV")).ok_or_else(|| Fail("not_found", ctx.t("這不是 B 站的影片網址", "This isn't a Bilibili video link")))?;
    Ok(json!({
        "ref": format!("bili:{id}"),
        "title": s("title").unwrap_or_default(),
        "uploader": s("uploader").or_else(|| s("channel")).unwrap_or_default(),
        "track": s("track"),
        "artist": s("artist").or_else(|| s("creator")),
        "duration": j["duration"].as_f64().unwrap_or(0.0),
        "thumbnail": s("thumbnail").map(|t| https_pic(&t)),
        "url": s("webpage_url").unwrap_or(url),
    }))
}

/// B 站的海外 CDN 不接受一次要整個檔（回 HTTP 567），一定要分段（Range）下載（2026-12-12 實測）
const CHUNK: [&str; 2] = ["--http-chunk-size", "10M"];

/// 最高位元率的音訊（不重新編碼）
fn audio(ctx: &Ctx, a: &Value) -> R<Value> {
    let dir = PathBuf::from(a["dir"].as_str().unwrap_or("."));
    let p = fetch(ctx, &dir, "source", &["-f", "bestaudio/best", CHUNK[0], CHUNK[1]], &url_of(a["ref"].as_str().unwrap_or("")))?;
    Ok(json!({ "path": p }))
}

/// 不含聲音的影片：maxHeight 以下最高的解析度；優先 H.264（演唱畫面的瀏覽器元件播不了 B 站的 HEVC）
fn video(ctx: &Ctx, a: &Value) -> R<Value> {
    let dir = PathBuf::from(a["dir"].as_str().unwrap_or("."));
    let h = a["maxHeight"].as_u64().unwrap_or(720);
    let f = format!("bv*[height<={h}][vcodec^=avc]/bv*[height<={h}][vcodec!^=hev]/bv*[height<={h}]/bv*");
    let p = fetch(ctx, &dir, "video", &["-f", &f, "-S", &format!("res:{h}"), CHUNK[0], CHUNK[1]], &url_of(a["ref"].as_str().unwrap_or("")))?;
    Ok(json!({ "path": p }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        Ctx { data: PathBuf::new(), ffmpeg: None, zh: true, site: Site { zh: "B 站", en: "Bilibili", classify: None } }
    }

    #[test]
    fn 編號換網址() {
        assert_eq!(url_of("bili:BV1BZbSzZEGT"), "https://www.bilibili.com/video/BV1BZbSzZEGT");
        assert_eq!(url_of("bili:BV1BZbSzZEGT_p3"), "https://www.bilibili.com/video/BV1BZbSzZEGT?p=3");
        assert_eq!(url_of("bili:BV1BZbSzZEGT_p1"), "https://www.bilibili.com/video/BV1BZbSzZEGT");
        assert_eq!(url_of("https://b23.tv/abc"), "https://b23.tv/abc");
    }

    #[test]
    fn 標題與長度() {
        assert_eq!(clean_title(r#"《<em class="keyword">晴天</em>》- <em class="keyword">周杰伦</em> &amp; 朋友"#), "《晴天》- 周杰伦 & 朋友");
        assert_eq!(parse_duration("4:30"), 270.0);
        assert_eq!(parse_duration("17:4"), 1024.0);
        assert_eq!(parse_duration("1:02:03"), 3723.0);
        assert_eq!(parse_duration(""), 0.0);
        assert_eq!(https_pic("//i0.hdslb.com/a.jpg"), "https://i0.hdslb.com/a.jpg");
        assert_eq!(https_pic("http://i0.hdslb.com/a.jpg"), "https://i0.hdslb.com/a.jpg");
    }

    #[test]
    fn 搜尋結果只列影片() {
        // 2026-12-12 實際搜尋 API 回傳的格式（精簡）
        let data = json!({
            "numPages": 50,
            "result": [
                { "type": "video", "bvid": "BV1BZbSzZEGT", "title": "《<em class=\"keyword\">晴天</em>》", "author": "VV音乐局", "duration": "4:30", "pic": "//i0.hdslb.com/bfs/archive/b72e.jpg" },
                { "type": "ketang", "bvid": "", "title": "鋼琴教程", "author": "x", "duration": "", "pic": "https://archive.biliimg.com/a.jpg" },
                { "type": "video", "bvid": "BV1fuyczcEHZ", "title": "周杰伦【晴天】", "author": "行千方知马", "duration": "5:17", "pic": "//i1.hdslb.com/b.jpg" }
            ]
        });
        let r = hits_of(&data, 1);
        let hits = r["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0]["ref"], "bili:BV1BZbSzZEGT");
        assert_eq!(hits[0]["title"], "《晴天》");
        assert_eq!(hits[0]["duration"], 270.0);
        assert_eq!(hits[0]["thumbnail"], "https://i0.hdslb.com/bfs/archive/b72e.jpg");
        assert_eq!(r["more"], true);
        assert_eq!(hits_of(&data, 50)["more"], false);
        assert_eq!(hits_of(&json!({}), 1)["more"], false);
    }

    #[test]
    fn 影片資料() {
        let j = json!({ "id": "BV1BZbSzZEGT_p2", "title": "晴天", "uploader": "VV音乐局", "duration": 269.766, "thumbnail": "http://i0.hdslb.com/x.jpg", "webpage_url": "https://www.bilibili.com/video/BV1BZbSzZEGT?p=2" });
        let m = meta_of(&ctx(), &j, String::new()).ok().unwrap();
        assert_eq!(m["ref"], "bili:BV1BZbSzZEGT_p2");
        assert_eq!(m["thumbnail"], "https://i0.hdslb.com/x.jpg");
        assert_eq!(url_of(m["ref"].as_str().unwrap()), "https://www.bilibili.com/video/BV1BZbSzZEGT?p=2");
        assert_eq!(meta_of(&ctx(), &json!({ "id": "123", "title": "x" }), String::new()).err().unwrap().0, "not_found");
    }
}
