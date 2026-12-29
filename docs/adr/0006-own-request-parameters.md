# ADR 0006：使用者自己加的 AI 請求參數（Mac）

- 日期：2026-12-29
- 狀態：已採用
- 決定者：使用者本人。要求「不同供應商、不同模型的請求欄位不一樣，讓使用者自己加」，並同意做成後處理裡模型下方的一個收合「進階」欄位。合併方式與範例是實作時選的。審查後使用者決定收窄：不加新的重試鏈、歷史欄位、上一版備份、錯誤分類、金鑰偵測、回答截斷防護、名稱字元與字數限制、限制回答長度的範例、和 Atype 自己送的相同的「不思考」範例。

## 背景

各家 `/chat/completions` 的欄位名稱和可用值不同。Atype 只自動送「不思考」欄位（[ADR 0005](0005-no-thinking.md)），其他參數沒有地方填。

## 決定

### 欄位

- 主要模型和備援模型各一個，依供應商分開存在 `atype.json`（`llm_request_fields`、`llm_fallback_request_fields`）。備援不沿用主要模型的：備援常是另一家，欄位名稱不同。
- 預設是空的。空的時候送出的請求和以前一模一樣。
- 內容是一個 JSON 物件。邊打邊檢查。只存打進去的文字：能解析且符合下面的規則才送，打到一半或寫錯時照樣存著方便改，但什麼都不多送，欄位下方會寫明。寫錯 JSON 只指出第幾行第幾個字。
- 最外層名稱不能是 `model`、`models`（OpenRouter 的替換清單）、`messages`、`prompt`、`stream`，不分大小寫。
- 內容不寫進日誌，`Debug` 輸出一律遮掉。
- Apple Intelligence 在本機執行，沒有這個欄位。

### 合併：最外層整個取代

使用者寫的每個最外層名稱，整個取代 Atype 同名的值，不做深層合併。例如 OpenRouter 的 `reasoning.effort` 和 `reasoning.max_tokens` 只能擇一，深層合併會拼出沒有人寫過的請求。寫什麼就送什麼。

同一件事的其他寫法也算衝突：物件裡有 `reasoning_effort`、`reasoning`、`thinking`、`enable_thinking`、`think`，或 `chat_template_kwargs`／`extra_body` 裡提到 thinking、reasoning 時，Atype 不送自己的「不思考」欄位。

### 被拒絕時

沿用原有的一次重試：400、422 而這次帶了 Atype 的「不思考」欄位時，拿掉它再送一次，使用者的欄位照送。重試成功就照舊記住這個網址和模型不收「不思考」欄位（到重開 App 為止）。

還是被拒就當一般錯誤：由備援接手或貼本機文字。使用者的欄位不會被自動拿掉，歷史紀錄照舊顯示狀態碼。

### 範例

點一下就加進欄位。依實際網址選，2026-12-29 對照官方文件：

| 網址                   | 範例                                                                | 依據                                                                                                                   |
| ---------------------- | ------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| Gemini                 | 少思考：`reasoning_effort: "low"`                                   | [OpenAI compatibility](https://ai.google.dev/gemini-api/docs/openai)                                                   |
| OpenRouter             | 少思考：`reasoning: {effort: "low", exclude: true}`                 | [Reasoning Tokens](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens)                                  |
| Groq                   | 少思考：`reasoning_effort: "low"`（只有部分模型接受，例如 gpt-oss） | [API Reference](https://console.groq.com/docs/api-reference)                                                           |
| CLI Proxy、OpenAI      | 少思考：`reasoning_effort: "low"`                                   | [Chat Completions](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create) |
| Anthropic、DeepSeek    | 沒有                                                                |                                                                                                                        |
| Ollama（連接埠 11434） | 沒有                                                                |                                                                                                                        |
| 其他自訂網址           | 不思考（vLLM）：`chat_template_kwargs: {enable_thinking: false}`    | [vLLM](https://docs.vllm.ai/en/latest/features/reasoning_outputs.html)                                                 |

和 Atype 自己送的相同的「不思考」（[ADR 0005](0005-no-thinking.md)）不做範例：成功時沒有任何差別，寫進欄位卻讓 Atype 不再送自己的那份，被拒時也就沒有重試。沒有範例的網址只有欄位裡的提示文字。

vLLM 範例只給 vLLM 伺服器，按鈕下方寫明不適用 Ollama：Ollama 會忽略 `chat_template_kwargs`，欄位裡有它又讓 Atype 不送自己的 `reasoning_effort`，模型反而照預設思考。所以連接埠 11434 不提供。合併規則不變，手打同樣內容仍照上面的規則。

模型不支援的值會照上面的規則當一般錯誤處理。

## 沒有選的做法

- **深層合併**：會拼出互斥的欄位組合。
- **依模型分開存**：換模型就要重填。
- **一欄一欄的名稱／值表格**：巢狀物件和型別（數字、布林）很難填；貼上官方文件的範例也不方便。
- **思考程度的下拉選單**：各家值不同，使用者只要能自己加。
- **保護鍵用清除的方式（默默拿掉）**：使用者會以為有送出。

## 限制

- 有些供應商會默默忽略不認得的名稱（Anthropic、Ollama 等），打錯字不會有任何提示。
- 使用者的欄位被拒時，每次聽寫都會失敗（改由備援或本機文字），直到改掉欄位。
- 回應照舊不看 `finish_reason`：自己設的 `max_tokens` 太小時，會貼出半段話。
