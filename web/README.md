# 網址匯入來源（MicNook 擴充）

讓 MicNook 可以貼上 YouTube、B 站以外的網址匯入歌曲：SoundCloud、Niconico 等影音網站，或直接的 mp3、mp4 連結。
這是**另外散布、使用者自己決定安裝**的擴充，不是 MicNook 本身的一部分；使用前請先看 [TERMS.md](TERMS.md)。

- `urlHosts` 是 `"*"`：MicNook 只把**其他來源都不認得的網址**交給它
- 讀資料、下載用 yt-dlp（跟 YouTube 來源同一套程式，在這個 repo 的 `src/lib.rs`）；不登入、不用 cookies
- 有加密或訂閱保護的音樂平台（網易雲、QQ 音樂、酷狗、Spotify、Apple Music、KKBOX…）一律不處理
- 歌曲來源寫成 `web:u<網址的 base64url>`（先拿掉 utm_*、fbclid 這類追蹤參數）：線上包廂的其他人、別台電腦都能用同一個編號匯入。
  網址太長（編號超過 128 字）時寫成 `web:h<雜湊>`，網址只記在這台的 `web-urls.json`
- 介面規格：MicNook 的 `docs/sources.md`（protocol 1）；設計：MicNook 的 `docs/import-url.md`

## 打包與發版

```bash
node pack.mjs web
```

改好 `web/source.json` 的版本，寫 `web/release-notes/<版本>.md`，推 `web-v<版本>` 標籤，
GitHub Actions 發草稿 Release；再跑 `node sign-release.mjs <版本> web` 簽章發佈，照印出的 SHA-256 與大小更新 `catalog.json`。
