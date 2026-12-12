# B 站匯入來源（MicNook 擴充）

讓 MicNook 可以搜尋 B 站（bilibili），並下載影片的音訊與畫面來匯入歌曲。
這是**另外散布、使用者自己決定安裝**的擴充，不是 MicNook 本身的一部分；使用前請先看 [TERMS.md](TERMS.md)。

- 搜尋直接問 B 站的搜尋 API；讀影片資料、下載用 yt-dlp（跟 YouTube 來源同一套程式，在這個 repo 的 `src/lib.rs`）
- 不登入：音訊照常，畫面到 1080p；大會員、付費影片不能匯入
- yt-dlp 先從 GitHub 下載，連不上時改用 PyPI 鏡像（清華、阿里雲）；Windows 的 Python 先從 python.org、再從 npmmirror。都核對 SHA-256
- 介面規格：MicNook 的 `docs/sources.md`（protocol 1）

## 打包與發版

```bash
node pack.mjs bilibili
```

改好 `bilibili/source.json` 的版本，寫 `bilibili/release-notes/<版本>.md`，推 `bilibili-v<版本>` 標籤，
GitHub Actions 發草稿 Release；再跑 `node sign-release.mjs <版本> bilibili` 簽章發佈，照印出的 SHA-256 與大小更新 `catalog.json`。
