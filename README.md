# Atype

按住熱鍵說話，放開就得到可以直接送出的**繁體中文**：去掉贅詞、保留中英夾雜、全形標點、中英之間有空格，不出簡體，不改你的意思。

這是自用的 Typeless。Mac 已經能用；iPhone 是下一步，做成和 Typeless 一樣的鍵盤。架構圖解在 [`docs/architecture.html`](docs/architecture.html)。

![Atype 的個人化頁面](docs/images/atype-mac-personal.png)

## 在 Mac 上安裝

只支援 Apple 晶片（M1 以後）的 Mac。LLM 整理可用 Gemini API key，或透過 CLIProxyAPI 使用已登入的供應商。

- **下載編好的 App**：到 [Releases](https://github.com/yck2024/Atype/releases/latest) 下載 zip，解壓縮，把 `Atype.app` 拖進「應用程式」再打開。App 已簽章並通過 Apple 公證，第一次打開時如果 macOS 提示這是從網路下載的 App，按「打開」就好。
  如果你現在用的是 0.3.5 或更早版本，請先手動下載新版並覆蓋「應用程式」裡的 Atype。從 0.3.6 起，之後有新版可在 App 內更新，也可以從選單列選「檢查更新...」。
  **注意**：0.4.0 起歷史紀錄會升級，0.3.9 或更舊的版本讀不了升級後的歷史紀錄，也啟動不了（見 [0.4.0 發佈說明](https://github.com/yck2024/Atype/releases/tag/v0.4.0)）。
- **自己編**：需要 Xcode Command Line Tools、Rust、bun、cmake，第一次約 5 到 10 分鐘。

```bash
git clone https://github.com/yck2024/Atype.git
cd Atype/apps/mac
bun install
bun run app:install      # 編譯並安裝到「應用程式」
```

兩種方式的詳細步驟、第一次設定（下載模型、設定 LLM、給權限）與每天的用法，都在 [`apps/mac/README.md`](apps/mac/README.md)。

## iPhone

跟 Typeless 一樣用法的鍵盤：點麥克風，Atype 收音後自動跳回原本的 App，說完字插在游標處；✦ AI 指令、提示詞、詞典、我的資料透過 iCloud 和 Mac 共用。辨識用 iPhone 內建的本機模型。

**沒有提供下載，要自己用 Xcode 編譯**（Xcode 26+、[XcodeGen](https://github.com/yonaskolb/XcodeGen)、Apple 帳號；免費帳號裝的 App 7 天後要重裝）：

```bash
cd Atype/apps/ios
xcodegen generate
open Atype.xcodeproj
```

把 Atype 與 AtypeKeyboard 兩個 target 的 Team 換成你的帳號，接上 iPhone 執行；再到「設定 → 一般 → 鍵盤 → 鍵盤 → 新增鍵盤」加入 Atype 並打開「允許完全取用」。

## 怎麼運作

```mermaid
flowchart LR
  K[按住主熱鍵] --> R[錄音]
  R --> S[本機辨識<br/>SenseVoice Small]
  S --> L{{LLM 整理<br/>Gemini 或 CLI Proxy · 2.5 秒預算}}
  L -->|回來| Z[本機排版]
  L -->|逾時或失敗| Z
  Z -->|最終輸出排版| P[貼到目前的 App 或輸出到剪貼簿]
  Z --> H[(歷史紀錄)]
  H --> B[[第二大腦<br/>iCloud Drive/service-db/Atype]]
```

- **聲音不離開這台 Mac**。只有辨識出來的文字會送到 LLM 整理，而且可以關掉。
- **中文的繁體與排版由程式處理**，不靠 LLM 記得。LLM 慢或失敗時，貼的是本機處理過的原文（Mac 設了[備援模型](apps/mac/README.md#ai-整理的備援模型)時會先換備援）。Mac 的日文排版與選單列複製見[每天怎麼用](apps/mac/README.md#每天怎麼用)。
- **每一筆輸入都存一份**到 `atype.jsonl` 和每日 Markdown，給之後的搜尋與摘要用。

## 目錄

| 路徑 | 內容 |
|---|---|
| [`apps/mac/`](apps/mac/README.md) | Mac App。Atype 自己的程式在 `src-tauri/src/atype/` |
| `apps/ios/` | iPhone App 與鍵盤（XcodeGen 專案），共用核心在 `AtypeCore/` |
| [`site/`](site/index.html) | 產品介紹頁（GitHub Pages） |
| [`docs/demo-script.md`](docs/demo-script.md) | 錄影與測試腳本 |
| [`docs/PLAN.md`](docs/PLAN.md) | 決策、下一步、iPhone 鍵盤計畫、模型、prompt、測試句 |
| [`docs/architecture.html`](docs/architecture.html) | 圖解架構：Mac 與 iPhone 鍵盤的流程、和 Typeless 的功能對照 |
| [`docs/archive/`](docs/archive/README.md) | 早期研究與商用版方案，不再維護 |

## 致謝

Mac 版的桌面殼（熱鍵、錄音、貼上、浮窗、模型執行）來自 CJ Pais 的 [Handy](https://github.com/cjpais/Handy)，MIT 授權，授權條款保留在 `apps/mac/LICENSE`。
