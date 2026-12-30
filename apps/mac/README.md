# Atype for Mac

按住熱鍵說話，放開就把整理好的繁體中文貼進目前的 App。

## 安裝與更新

有兩種方式，裝好的 App 一樣。只支援 Apple 晶片（M1 以後）的 Mac。

### 方式一：下載編好的 App（不用裝開發工具）

1. 到 [Releases](https://github.com/yck2024/Atype/releases/latest) 下載 `Atype-<版本>-macos-arm64.zip`，解壓縮，把 `Atype.app` 拖進「應用程式」。
2. 打開 Atype。下載的 App 已用開發者的 Developer ID 簽章並通過 Apple 公證；第一次打開時如果 macOS 提示這是從網路下載的 App，按 **「打開」** 就好。
3. 更新：Atype 會自己檢查新版本（打開後與大約每天一次，錄音中不會打擾）。有新版會跳出「有新版 Atype X.Y.Z」，按 **「立即更新」** 就會下載、驗證簽章、換掉 App 並重新啟動；按「稍後」隔天會再問。也可以從選單列圖示選「檢查更新...」。輔助使用權限通常會保留（見下面「輔助使用權限」）。0.3.5 或更早的版本沒有這個功能，要手動下載一次新版覆蓋 `/Applications/Atype.app`。
   **注意**：0.4.0 起歷史紀錄會升級，0.3.9 或更舊的版本讀不了升級後的歷史紀錄，也啟動不了（見 [0.4.0 發佈說明](https://github.com/yck2024/Atype/releases/tag/v0.4.0)）。

### 方式二：自己從原始碼編

需要 Xcode Command Line Tools、Rust（`rustup`）、[bun](https://bun.sh)、cmake（`brew install cmake`）。完整的 Xcode 不需要。第一次約 5 到 10 分鐘。自己編的 App 不會被擋。

```bash
git clone https://github.com/yck2024/Atype.git
cd Atype/apps/mac
bun install
bun run app:install    # 編譯 release 版，裝到 /Applications/Atype.app 並啟動
```

更新：`git pull` 後再跑一次 `bun run app:install`。自己編的 App 也會收到新版提示；按「立即更新」會換成下載版（Developer ID 簽章），換完要照下面的方式重新加一次輔助使用權限。開發時（`bun run tauri dev`）不檢查更新。

只想打包（不安裝、不動 `/Applications`）：`bun run app:package`，會在 `apps/mac/` 產生 `Atype-<版本>-macos-arm64.zip`；找得到更新簽章金鑰時還會產生 App 內更新用的檔案（見「發佈新版本」）。

### 輔助使用權限（兩種方式都要）

Atype 要能把字貼進其他 App，需要「系統設定 → 隱私權與安全性 → 輔助使用」打開 Atype。麥克風權限會在第一次錄音時詢問。

下載的 App 用固定的 Developer ID 簽章，更新後授權通常會保留。如果 macOS 又要求授權，或設定頁一直顯示「等待中」：在清單裡選 Atype 按「−」刪掉，按「＋」重新加入 `/Applications/Atype.app`，然後結束 Atype 再打開。還是不行就執行 `tccutil reset Accessibility com.atype.mac`，再打開 Atype 重新授權。

自己從原始碼編的版本預設是 ad-hoc 簽章，**每次重新安裝或更新後**清單裡的 Atype 會看起來是開的但其實失效，要照上面的方式刪掉重加。

開發時用 `bun run tauri dev`。這時沒有 Atype.app，權限算在啟動它的終端機（例如 iTerm）身上，所以要給的是終端機的麥克風與輔助使用權限。開發版與安裝版共用同一份設定、模型與歷史。

## 第一次設定

1. **模型**：首頁選 SenseVoice Small（約 240 MB）。想比較就到「模型」頁再下載 Qwen3-ASR 0.6B。
2. **LLM 整理**：可直接用 Gemini API key，也可用 CLIProxyAPI 已登入的供應商。Gemini：到 https://aistudio.google.com/apikey 建立 key，再到側邊欄「後處理」選 Gemini 並貼上。CLI Proxy：先啟動 CLIProxyAPI 並在該工具登入供應商，接著在「後處理」選 CLI Proxy；預設網址是 `http://127.0.0.1:8317/v1`，網址可自行修改。使用 localhost 或私人 LAN 位址時，Proxy API 金鑰可留空；其他網址需要填入 CLIProxyAPI 設定的 `api-key`。按模型旁的重新整理，再選要用的模型。Gemini 預設模型是 `gemini-3.1-flash-lite`，提示詞預設「整理口語（zh-TW）」。沒有設定 LLM 也能轉錄，並在本機去掉明顯的贅詞，只是不會整理語句或幫你寫信。
3. **熱鍵**：主轉錄預設用 **F1**，AI 指令預設用 **F2**。按下去如果變成調整螢幕亮度，改按 **fn + F1**／**fn + F2**，或到「系統設定 → 鍵盤 → 鍵盤快速鍵⋯ → 功能鍵」打開「使用 F1、F2 等按鍵作為標準功能鍵」。
   - **換鍵**：主轉錄在「一般」、AI 指令在「後處理」點目前的按鍵，再按新的組合。若要把 Fn 本身設為熱鍵，請把「系統設定 → 鍵盤 → 按下 🌐 鍵時」設成「不執行任何操作」。
   - **升級**：首次啟動時，若主轉錄仍用舊版預設的 Option + Space，且沒有其他 Atype 快捷鍵設為 F1，就自動改成 F1，不必先選模型。其他情況會保留原本的按鍵。AI 指令快捷鍵同理：仍用舊版預設的 Option + Shift + Space、且 F2 沒被其他 Atype 快捷鍵占用時，改成 F2。
   - **重設**：主轉錄會改回 F1，AI 指令會改回 F2。如果其他 Atype 快捷鍵已設為同一個鍵，請先更改占用它的快捷鍵。切換鍵盤後端時，若某個快捷鍵與新後端不相容、它的預設鍵（F1／F2）又已被占用，Atype 會保留原設定、不註冊該鍵；請在該快捷鍵的設定頁選擇相容的按鍵。

## 每天怎麼用

| 動作                                | 做法                                                                                                                                                                                                            |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 說一段話                            | 按住主熱鍵說，放開就貼上                                                                                                                                                                                        |
| 說很長一段                          | 輕按一下主熱鍵開始，說完再按一下                                                                                                                                                                                |
| 取消                                | 錄音中按 Esc，或在載入語音模型時按 Esc                                                                                                                                                                          |
| 找回剛才的文字                      | 側邊欄「歷史紀錄」，或在選單列圖示選「複製最新轉錄」                                                                                                                                                            |
| 請 AI 幫你寫（信、訊息、會議記錄…） | 按住 **AI 指令快捷鍵**說內容或大綱，開頭可以說「回信」「條列」「會議記錄」「翻英文」等口令。可以設成主熱鍵再加一個鍵（例如主熱鍵右 ⌘ + 右 ⌥、AI 指令右 ⌘ + 右 ⌥ + ←）：先按主熱鍵開始說，中途補按 ← 就升級成 AI |

- **主熱鍵**預設只在本機處理（辨識、詞典、去贅詞、繁體與排版），放開就貼上，不經過 AI。想讓它也修語句，到「個人化」打開「主熱鍵也用 AI 整理」（會慢 1～2 秒，固定用「整理口語」提示詞）。
- **AI 指令快捷鍵**用「後處理」頁選的提示詞（預設「萬用口令」，依口令選格式），缺的資訊標【待補】，不會自己編。等多久（預設 12 秒）在「個人化」頁設定。內建提示詞：整理口語、萬用口令、正式信件、訊息回覆、改成正式語氣、條列重點、會議記錄、待辦清單、公告／通知、翻譯（中↔英，自動判斷方向）；都可以在「後處理」頁修改。
- **不思考**：AI 整理只是改寫文字，所以主要和備援模型、兩個快捷鍵都要求模型不要思考。直接用 Gemini 時，只有 2.5 能要求不思考，其他 Gemini 模型改要求最低程度（`minimal`）。模型不收這個要求時會悄悄拿掉再試一次；有些模型或 proxy 收到了也還是會思考。這個要求沒有開關；想自己指定思考程度，用下一列的「自己加請求參數」。見 [ADR 0005](../../docs/adr/0005-no-thinking.md)。
- **自己加請求參數**：「後處理」主要模型和備援下方各有一個收合的「進階」欄位（Apple Intelligence 沒有），填一個 JSON 物件，加進送給 AI 的請求，依供應商分開存。預設空白；寫了思考欄位就取代上面的「不思考」。見 [ADR 0006](../../docs/adr/0006-own-request-parameters.md)。
- **換 AI 風格**：按 **Shift + F2**（F2 調亮度時按 fn + Shift + F2）在輪播清單裡換 AI 指令用的提示詞，浮窗會出現約 1.5 秒的「AI 風格：正式信件／回信（2/2）」。選好的風格會一直留著，直到再按一次。F2 錄音中也能按：錄音卡片下方會閃出新風格（上方的即時文字不受影響），這一段用錄音結束（按住說話時放開 F2，或再按一次 F2）那一刻的風格，錄音不會因此停止或重來。按住 F2 說話時按 Shift 能不能換風格，要看 macOS 有沒有在 Shift 按著時送出 F2 的按鍵重複：很快點一下 Shift 可能沒有反應，但不會因此結束錄音。F1 錄音中或 AI 已經在處理時按下不會有反應。清單預設是萬用口令 → 正式信件／回信，在「後處理 → 提示詞」最多放 5 個、可排序，自訂提示詞也可以。選單列下拉的「AI 風格」也能直接點選。這個切換只影響這台 Mac，不會推送到 iPhone。AI 後處理關閉時，Shift + F2 和選單列的「AI 風格」清單也一起停用。
- **第一次按下**：語音模型還沒載入時（剛開啟 App，或閒置後模型已卸載），浮窗先顯示「載入語音模型中…」，變成「就緒」後才開始錄音，不必再按第二次；載入失敗會自動重試一次，仍失敗就顯示「語音模型載入失敗」，App 不會關閉。
- **浮窗**：一般聽寫是圓點；AI 指令從錄音開始就換成旋轉的彩色外框、✦、目前的 AI 風格名稱和彩色波形；AI 整理或撰寫時顯示「AI 整理中…」「AI 撰寫中…」。浮窗樣式選「即時」（預設）時，卡片會邊說邊顯示辨識出的文字；不支援串流的模型顯示的是預覽，貼上的仍以放開後的完整辨識為準。這種預覽可在「進階」關掉「非串流模型的即時預覽」。
- **詞典**（「個人化」頁）：修正常聽錯的人名、產品名。中文詞只填正確寫法就會自動比對同音字；英文詞要填聽錯的拼法。在本機處理，不開 AI 也有效。詞典視窗可以匯入、匯出 CSV（第一欄正確寫法，其餘欄錯法；匯入只新增）。在「歷史紀錄」選取聽錯的字、按書本圖示，填正確寫法就加進詞典；詞典比對的是原話，選的字不在原話裡時會切到原話讓你重選。
- **日文空格**：Mac 貼上、只輸出到剪貼簿，或從選單列「複製最新轉錄」時，若要送出的文字含平假名或片假名，就會去掉日文片段內多餘的半形空格，例如 `帰っ てからも 冷め ちゃ うね。` → `帰ってからも冷めちゃうね。`。英文字母或數字旁的空格不受這一步影響。去空格在詞典之後，因此詞條刻意留的「田中 花子」在「田中 花子さん」裡也會接起來；整段若只剩漢字就不去空格。選單列複製優先用後處理結果，沒有才用詞典修正過的原始轉錄。這一步不改寫歷史紀錄裡的原話與整理結果，也不改第二大腦；歷史紀錄的「貼上的」那段記的是實際送出的文字。
- **去贅詞**（「個人化」→「整理」）：中文的「嗯、呃」、單獨成一句的「啊」「欸」、後面還有字的「那個，」「就是，」和「我我我」這類口吃在本機刪掉，不開 AI 或 AI 逾時也乾淨。句尾的「這個。」「就是。」可能是答案，不動；「研究研究」「謝謝」「好好好」這類正常重疊不動。
- **AI 指令短句直接貼**：AI 指令的風格只是整理（「整理口語」，或「萬用口令」沒說格式）時，6 個字以內的短句不等 AI 直接貼上；字數在「個人化」調，0 = 關閉。翻譯、寫信等會改寫的風格一律用 AI。
- **翻譯（中↔英）**：說中文翻成英文，說英文翻成台灣正體中文，方向自動判斷。
- **每個 App 記住 AI 風格**：在 Mail 用正式信件、在 Slack 用訊息回覆，下次在那個 App 按 AI 指令就從同一個風格開始；Shift + F2 也從那個風格往下換。只記 App 的識別碼和風格，不讀 App 裡的文字，不需要新權限。可在「個人化」關掉。

**Dock**：設定完成後，Atype 開啟時只出現在選單列，不會出現在 Dock。從選單列圖示打開設定視窗時 Dock 才會暫時出現圖示，關掉視窗就消失。想每次開啟都顯示視窗，到「進階」關掉「隱藏啟動」。

## 歷史紀錄裡的 AI 整理

每筆紀錄顯示實際貼上的文字；跑過 AI 的下面多一行：哪個模型幾秒回應、是不是改用備援、或 AI 沒回應（沒設備援而 AI 回了空白時，什麼都不貼）。按「詳情」可以切換「貼上的／原話」，並看每個試過的模型、結果、花的時間和送出的字數。

頁面上方的「AI 整理穩不穩」是目前主要模型最近 7 天或 30 天的回應比例、通常花多久、備援回應幾次、最常見的失敗原因和短中長文字的比例；「只看有問題的」列出用過備援或失敗的紀錄。這些只記數字、不記文字，紀錄刪掉後再保留 30 天。見 [ADR 0004](../../docs/adr/0004-llm-history.md)。

## AI 整理的備援模型

主要的模型失敗或太慢時，可以自動改用另一個模型，例如主要端點只在某些網路連得到。預設關閉。

1. 「後處理」→ 供應商選 CLI Proxy，填網址（含 `/v1`），按模型旁的重新整理，選主要模型。
2. 同一區的「備援」選供應商。同一個 proxy 換模型就再選一次 CLI Proxy，然後選「備援模型」。
3. 「備援基礎網址」（CLI Proxy 與 Custom 才有）和「備援 API 金鑰」都是選填，只給備援用，主要模型不會用到；每個供應商各存一份。留空就用該供應商已存的網址與金鑰，所以同一個供應商也可以讓主要和備援用不同的網址或金鑰。備援填了自己的網址時，已存的金鑰不會送過去：那個網址要金鑰就在「備援 API 金鑰」填。

**怎麼切換。** 平常先試主要的模型。主要模型連不上、回錯誤、回空白，或太久沒回應（自動：AI 指令 4 秒、主熱鍵 1.5 秒；也可以自己設秒數）時，這一次由備援回答。連不上、回錯誤或回空白，之後**順序反過來**：先問備援，不再等主要模型。只是太慢的話，看「備援」下面的「主要模型太慢時」：

- **只有這一次用備援**（預設）：下一次聽寫照樣先問主要模型。
- **之後都先用備援**：順序反過來，按「改回主要模型」就換回來；重開 App 或到了隔天也會改回。

順序反過來的時候：

- 切換的那一次，貼上後懸浮窗會顯示「主要模型沒有回應，改用備援」6 秒。
- 反過來的期間，錄音與整理時的懸浮窗多一個小標記，寫著用的是哪個模型。
- 按標記或提示上的「改回主要模型」就立刻改回；錄音中按也有效，不會停止錄音，也不會搶走輸入中的視窗焦點。
- 不按的話，重開 App 或到了隔天會自動改回。這個順序只記在記憶體，不會改你存的設定。
- 反過來時備援也失敗，就再試一次主要模型；回得來就恢復原順序，否則貼本機處理過的文字。
- API 金鑰被拒絕和其他錯誤一樣，順序會反過來。公開網址的 CLI Proxy 沒填金鑰時照舊不送出，紀錄檔寫一行；備援回答這一次，順序不變。
- 懸浮窗樣式設「無」時看不到提示與標記，也沒有按鈕可按；順序在重開 App 或到了隔天改回。

**時間。** 備援另外有完整的時間預算。主要的等多久，在「備援」下面的「等主要模型多久」設：

- **自動**（預設）：最多用時間預算的 60%，且不超過 4 秒。所以設了備援最久多等 4 秒（主熱鍵預設 2.5 秒 → 4 秒，AI 指令 12 秒 → 16 秒）。
- **自訂秒數**（2–30）：兩個熱鍵都照你設的秒數等，比時間預算長也一樣。等越久，越少改用備援；但主要模型真的卡住時，也要等更久。連不上的端點仍然最多 1 秒就放棄。

沒設備援時這個設定沒有作用。這次是誰回答的，在「歷史紀錄」那一筆下面就看得到。Apple Intelligence 不能當備援。數字與理由見 [ADR 0003](../../docs/adr/0003-llm-fallback.md)。

## 換 App 圖示

圖示用你自己 CLIProxyAPI 的 GPT 生圖產生，風格對齊你其他 App（LogScope 的松鼠、Tako 的章魚、Omi Ear 的蝙蝠）。

```bash
cd apps/mac
export CLIPROXY_BASE_URL=http://127.0.0.1:8317     # 你的 CLIProxyAPI 位址
export CLIPROXY_API_KEY=你在 CLIProxyAPI 設定的 api-key
bun run icon:gen                 # 產生 3 張大象候選，存到 ~/Desktop/atype-icons
bun run icon:gen owl 4           # 或貓頭鷹 4 張；meerkat 是狐獴
bun run icon:gen elephant 2 --ref ~/Desktop/tako.png   # 照某張既有圖示的畫風重畫
bun run icon:set ~/Desktop/atype-icons/<選中的檔案>.png  # 裁成 macOS 圓角、加陰影、換掉所有圖示
bun run app:install
```

- 模型預設 `gpt-image-2`，可用 `ATYPE_ICON_MODEL` 改成你 `/v1/models` 列出的圖像模型。
- 想拿既有 App 的圖示當參考：`sips -s format png "/Applications/Tako.app/Contents/Resources/$(defaults read /Applications/Tako.app/Contents/Info CFBundleIconFile | sed 's/\.icns$//').icns" --out ~/Desktop/tako.png`
- 已經是完整圓角圖示、四角透明的 PNG 用 `bun run icon:set --as-is <檔案>`。
- 已經是圓角圖示但四周是白底（例如 JPG）用 `bun run icon:set --on-grid <檔案>`，會照 macOS 圖示網格把圓角框挖出來。目前的鸚鵡圖示就是這樣做的，原圖在 `design/atype-icon-source.jpg`。
- `icon:set` 同時更新 App 圖示與 App 內左上角的 logo；選單列的小圖示維持單色剪影（macOS 規定）。
- 換完 Finder 或 Dock 還是舊圖時：`killall Dock`。
- 提示詞在 `scripts/icon-prompts.ts`，可以直接改。

## 資料放在哪

| 東西                                 | 位置                                                                                   |
| ------------------------------------ | -------------------------------------------------------------------------------------- |
| 設定、`atype.json`、歷史資料庫、錄音 | `~/Library/Application Support/com.atype.mac/`                                         |
| 下載的 GGUF 模型                     | `~/.cache/huggingface/hub/`                                                            |
| 第二大腦                             | iCloud 雲碟的 `service-db/Atype/`（沒有 iCloud Drive 時在上面的資料目錄裡的 `brain/`） |
| Log                                  | `~/Library/Logs/com.atype.mac/`                                                        |

第二大腦每一筆寫兩處：`atype.jsonl`（時間、依歷史紀錄整理的文字、原始辨識、是否經過 LLM）與 `年/年-月-日.md` 的每日紀錄。App 的歷史紀錄只保留最近 300 筆，第二大腦不會刪。

## 個人化頁面與 `atype.json`

側邊欄「個人化」可以看今天、本週、累計說了多少字，選第二大腦資料夾並在 Finder 打開，調整 LLM 時間預算與開關，還有一個「試試看」框直接看中文排版效果。這些設定存在 `atype.json`，也可以用文字編輯器改，存檔後下一次錄音就生效。

| 欄位                            | 預設                             | 意思                                                                      |
| ------------------------------- | -------------------------------- | ------------------------------------------------------------------------- |
| `zh_post_enabled`               | `true`                           | 每次都跑確定性中文層（繁體、全形標點、中英空格）                          |
| `llm_timeout_ms`                | `2500`                           | LLM 的時間預算，超過就貼原文；設了備援時先等主要模型（見上）              |
| `llm_on_main_hotkey`            | `false`                          | 主熱鍵也經過 LLM 整理（後處理開著時）                                     |
| `brain_enabled`                 | `true`                           | 寫入第二大腦                                                              |
| `brain_dir`                     | `null`                           | 第二大腦資料夾，`null` 用預設；可填 `~/Documents/Obsidian/Atype` 這類路徑 |
| `dictionary`                    | `[]`                             | 詞典，`{"term": "iCloud", "aliases": ["iclo"]}` 的清單                    |
| `command_timeout_ms`            | `12000`                          | AI 指令快捷鍵的時間預算；設了備援時先等主要模型（見上）                   |
| `style_rotation`                | `["atype_smart", "atype_email"]` | Shift + F2 依序輪流的提示詞 id，最多 5 個（在「後處理」頁編輯）           |
| `live_preview`                  | `true`                           | 「即時」浮窗對不支援串流的模型顯示即時預覽（開關在「進階」）              |
| `llm_fallback`                  | `null`                           | 備援的供應商與模型，`null` = 關（在「後處理」頁編輯）                     |
| `llm_fallback_api_keys`         | `{}`                             | 備援自己的金鑰，按供應商分開（在「後處理」頁填），不填沿用供應商的        |
| `llm_fallback_base_urls`        | `{}`                             | 備援自己的網址，按供應商分開（在「後處理」頁填），不填沿用供應商的        |
| `llm_timeout_stays_on_fallback` | `false`                          | 主要模型太慢時，之後是否都先用備援（在「後處理」頁選）                    |
| `llm_main_wait_secs`            | `null`                           | 等主要模型幾秒（2–30），`null` = 自動（在「後處理」頁設）                 |
| `llm_request_fields`            | `{}`                             | 主要模型的額外請求參數，按供應商分開（在「後處理」頁的「進階」填）        |
| `llm_fallback_request_fields`   | `{}`                             | 備援的額外請求參數，按供應商分開，不沿用主要模型的                        |
| `defaults_version`              | —                                | App 自己管理，不用改                                                      |
| `shared_command_prompt_id`      | `null`                           | 與 iPhone 共用的 AI 指令提示詞，App 自己管理，不用改                      |

## 程式結構

桌面殼來自 [Handy](https://github.com/cjpais/Handy) v0.9.8（MIT）：熱鍵、錄音、可靠貼上、Secure Input、浮窗、模型下載與執行、歷史。Atype 自己的部分都在 `src-tauri/src/atype/`：

| 檔案                | 做什麼                                                                                                                                                                                                                                                                   |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `zh_post.rs`        | 確定性中文層。只有偵測到真正的簡體字才跑 OpenCC `s2twp`（软件→軟體、网络→網路），台北、著名、後面這類共用字不會誤判；中文句子的標點轉全形，保留 3.5、3:30、example.com、1,000；中英數之間加空格；另有中文去贅詞與口吃（嗯、呃、單獨的「那個，」、我我我），在 LLM 之前跑 |
| `japanese.rs`       | 中文層與 LLM 共用的日文判定：有平假名（或語言設為 ja）就保留日文漢字（本当、会議，繁體舊字形換回日文字形）、用日文標點，並提醒 LLM 維持日文；只有片假名不會觸發這個判定。輸出時的去空格另見[每天怎麼用](#每天怎麼用)                                                     |
| `config.rs`         | 讀寫 `atype.json`，決定第二大腦資料夾                                                                                                                                                                                                                                    |
| `commands.rs`       | 個人化頁面用的指令：讀寫設定、使用量統計、套用中文排版、打開第二大腦資料夾                                                                                                                                                                                               |
| `live_preview.rs`   | 不支援串流的模型的即時預覽：何時辨識、辨識哪一段聲音、文字怎麼累加                                                                                                                                                                                                       |
| `long_audio.rs`     | SenseVoice 的長錄音：超過 15 秒就在安靜處切段，逐段辨識再接起來                                                                                                                                                                                                          |
| `attempts.rs`       | 每次問模型的紀錄（不含文字）與歷史紀錄頁上方的統計                                                                                                                                                                                                                       |
| `brain.rs`          | 第二大腦：收到歷史紀錄新增或更新的事件就寫入                                                                                                                                                                                                                             |
| `defaults.rs`       | 一次性把 Atype 的偏好套到既有設定（後處理開、繁體、歷史 300 筆）                                                                                                                                                                                                         |
| `style.rs`          | Shift + F2 輪播 AI 風格：下一個風格、跳過已刪的提示詞、小標籤與選單列清單                                                                                                                                                                                                |
| `app_style.rs`      | 每個 App 記住 AI 風格：只讀前景 App 的 bundle id，記在 `atype.json`                                                                                                                                                                                                      |
| `fallback.rs`       | AI 整理的備援：主要模型失敗或太慢時改用第二個模型，決定之後先問誰、兩次嘗試各有多少時間                                                                                                                                                                                  |
| `request_fields.rs` | 使用者自己加的 AI 請求參數：檢查、依供應商保存、範例，以及何時取代「不思考」欄位                                                                                                                                                                                         |
| `update.rs`         | App 內更新：打開後與每天檢查 GitHub release 的 `latest.json`，錄音與轉錄結束後才跳「立即更新／稍後」，下載、驗證簽章、換掉 App 後重新啟動                                                                                                                                |
| `mod.rs`            | 中文模型清單與推薦順序、主熱鍵是否走 LLM                                                                                                                                                                                                                                 |

掛到殼上的地方：`actions.rs` 的輸出處理（LLM 時間預算、備援與中文層）與主熱鍵、`managers/model.rs` 的模型清單、`managers/transcription.rs` 的即時預覽與長錄音分段、`llm_client.rs` 的連線時限、錯誤種類、不思考欄位與使用者的請求參數、`shortcut/mod.rs` 的備援模型清單、`overlay.rs` 的備援提示與標記、`lib.rs` 的初始化、`--polish` 指令、更新外掛與選單的「檢查更新...」、`settings.rs` 的預設值、`managers/history.rs` 的欄位與紀錄、歷史紀錄頁。

相對 Handy 移除的：24 個介面語言（只留英文與繁中）、Windows / Linux 打包、Handy 的更新畫面（改成 `update.rs` 的原生提示，更新來源是本專案的 GitHub release）、新版本說明彈窗、捐款按鈕、上游 CI 與開發文件。不定期跟上游同步，需要時挑單一修正搬過來。

## 發佈新版本

App 內更新用 Tauri 的 updater：App 讀 `https://github.com/yck2024/Atype/releases/latest/download/latest.json`，版本比自己新就提示，下載 `latest.json` 指到的 `.app.tar.gz`，用 `tauri.conf.json` 裡的公鑰驗證簽章後換掉 App。所以每個 release 都要附上 `latest.json` 與簽過的更新檔，已安裝的 App 才看得到新版。

1. 改版本號：`package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`（與 `Cargo.lock`）。
2. 在 `apps/mac` 打包，用 Developer ID 簽章並公證：

   ```bash
   APPLE_SIGNING_IDENTITY="Developer ID Application: …" \
   APPLE_API_KEY=… APPLE_API_ISSUER=… APPLE_API_KEY_PATH=…/AuthKey_….p8 \
   RELEASE_NOTES_FILE=/path/to/notes.md \
   bun run app:package
   ```

   - 公證：有 `APPLE_API_*`（或 `APPLE_ID`、`APPLE_PASSWORD`、`APPLE_TEAM_ID`）時 Tauri 在編譯時公證並 staple；也可以改給 `NOTARY_PROFILE`（`xcrun notarytool store-credentials` 存的 keychain profile），由腳本公證並 staple。兩種都在做 zip 與更新檔之前完成。
   - 更新簽章：腳本從同步的 Google 雲端硬碟 `My Drive/app-signing-keys/Atype/` 讀 `atype-updater.key` 與 `atype-updater.key.password`（`ATYPE_UPDATER_KEY_DIR` 可換資料夾）。金鑰與密碼只放在那裡，不進 repo、不印出來。
   - `RELEASE_NOTES_FILE` 寫進 `latest.json` 的 `notes`，沒給就是「Atype <版本>」。
   - 輸出最後不能有 `WARNING`（沒公證，或找不到更新金鑰）。

3. 腳本在 `apps/mac/` 產生四個檔案：
   - `Atype-<版本>-macos-arm64.zip`：第一次安裝用的下載檔
   - `Atype-<版本>-macos-arm64.app.tar.gz`：更新檔
   - `Atype-<版本>-macos-arm64.app.tar.gz.sig`：更新檔的簽章
   - `latest.json`：更新資訊（版本、說明、簽章、`releases/download/v<版本>/` 下的更新檔網址）
4. 建 GitHub release：tag 一定是 `v<版本>`（`latest.json` 裡的網址用這個 tag），四個檔案都附上，直接發佈成正式版（不是 draft 或 pre-release，`releases/latest` 只指向最新的正式版）：

   ```bash
   V=0.3.6
   gh release create "v$V" --title "Atype $V (Mac, Apple silicon)" --notes-file /path/to/notes.md \
     "Atype-$V-macos-arm64.zip" "Atype-$V-macos-arm64.app.tar.gz" \
     "Atype-$V-macos-arm64.app.tar.gz.sig" latest.json
   ```

5. 確認：`curl -sL https://github.com/yck2024/Atype/releases/latest/download/latest.json` 看到新版本號；在舊版 App 從選單列選「檢查更新...」會跳出新版提示。

更新簽章金鑰遺失或外流時，要產生新的金鑰對、換掉 `tauri.conf.json` 的 `plugins.updater.pubkey`，已安裝的 App 要手動安裝一次新版才收得到之後的更新。

## 開發與測試

```bash
bun run build                                  # 前端型別檢查與建置
cd src-tauri && cargo test                     # 含 atype 模組
cargo run -- --polish "我们明天下午3:30开会,地点在Costco旁边."
# → 我們明天下午 3:30 開會，地點在 Costco 旁邊。
```

`--transcribe-file 檔案.wav --model 模型id --json` 可以不開麥克風直接辨識一段 16 kHz 單聲道 WAV，`--list-models` 列出可用的模型 id。

Linux 不是目標平台，但可以在 Linux 上編譯與跑測試，用來檢查改動：

```bash
apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
  librsvg2-dev libasound2-dev libxdo-dev libgtk-layer-shell-dev cmake clang
# ort 需要 onnxruntime 1.24.2；拿不到 cdn.pyke.io 時用官方動態庫
curl -L https://github.com/microsoft/onnxruntime/releases/download/v1.24.2/onnxruntime-linux-x64-1.24.2.tgz | tar xz
export ORT_LIB_LOCATION=$PWD/onnxruntime-linux-x64-1.24.2 ORT_PREFER_DYNAMIC_LINK=1 ORT_SKIP_DOWNLOAD=1
export LD_LIBRARY_PATH=$ORT_LIB_LOCATION/lib
cd apps/mac && bun install && bun run build && cd src-tauri && cargo test
```
