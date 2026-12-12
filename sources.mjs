// 這個 repo 打包的三個來源（pack.mjs、sign-release.mjs、release.yml 共用）
import path from "node:path";
import { fileURLToPath } from "node:url";

export const DIR = path.dirname(fileURLToPath(import.meta.url));

export const SOURCES = {
  // 推 v<版本> 標籤
  youtube: { dir: DIR, bin: "source-youtube", zip: "micnook-source-youtube", tag: "v", title: "YouTube 匯入來源" },
  // 推 bilibili-v<版本> 標籤
  bilibili: { dir: path.join(DIR, "bilibili"), bin: "source-bilibili", zip: "micnook-source-bilibili", tag: "bilibili-v", title: "B 站匯入來源" },
  // 推 web-v<版本> 標籤
  web: { dir: path.join(DIR, "web"), bin: "source-web", zip: "micnook-source-web", tag: "web-v", title: "網址匯入來源" },
};

/** 參數裡的來源名稱（沒給就是 youtube） */
export function pick(name) {
  const s = SOURCES[name ?? "youtube"];
  if (!s) {
    console.error(`不認得的來源 ${name}（${Object.keys(SOURCES).join("、")}）`);
    process.exit(1);
  }
  return s;
}
