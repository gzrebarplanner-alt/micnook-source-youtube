# YouTube 匯入來源（MicNook 擴充）

> 這個 repo 現在打包兩個來源：YouTube（這份說明）與 [B 站](bilibili/README.md)。兩個都靠 yt-dlp，共用的程式在 `src/lib.rs`。

讓 MicNook 可以搜尋 YouTube，並下載影片的音訊與畫面來匯入歌曲。
這是**另外散布、使用者自己決定安裝**的擴充，不是 MicNook 本身的一部分；使用前請先看 [TERMS.md](TERMS.md)。

- 裝好後就在背景從 GitHub 的 [yt-dlp/yt-dlp](https://github.com/yt-dlp/yt-dlp) 下載 yt-dlp（Windows 是 Python 跑的 zipapp `yt-dlp`，另外從 python.org 下載 embeddable Python；Mac 是 `yt-dlp_macos`），放在 MicNook 給這個擴充的資料夾；之後每 3 天更新一次
- GitHub、python.org 連不上時（例如在中國）：Windows 的 Python 改從 npmmirror 下載同一個檔；yt-dlp 改從 PyPI 鏡像（清華、阿里雲）拿 wheel、組成同樣的 zipapp。都核對 SHA-256。Mac 的 yt-dlp 只有 GitHub 有
- 測試鏡像：設環境變數 `MICNOOK_SOURCE_MIRROR_ONLY=1` 就跳過官方下載點
- 介面規格：MicNook 的 `docs/sources.md`（protocol 1）
- 這個擴充沒有 MicNook 的官方簽章，安裝時 App 會標示「未簽章」

## 打包

```bash
node pack.mjs
```

產生 `dist/micnook-source-youtube-<版本>.zip`，在 MicNook 的「設定 → 匯入來源 → 安裝來源…」選這個檔。
本機打包要先準備 Mac 版執行檔（見 pack.mjs 檔頭）。

## 發版

YouTube：改好 `Cargo.toml`、`source.json` 的版本，寫 `release-notes/<版本>.md`，推 `v<版本>` 標籤：
GitHub Actions（`.github/workflows/release.yml`）會在 Mac 與 Windows 上各編一份、打包、發 Release，
再跑 `node sign-release.mjs <版本>` 簽章發佈，照印出的 SHA-256 與大小更新 `catalog.json`。
B 站：見 [bilibili/README.md](bilibili/README.md)（標籤是 `bilibili-v<版本>`）。

原始碼與下載：<https://github.com/gzrebarplanner-alt/micnook-source-youtube>（Releases 放打包好的 zip）。
