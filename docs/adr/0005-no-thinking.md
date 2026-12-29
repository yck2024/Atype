# ADR 0005：AI 整理一律要求模型不要思考（Mac）

- 日期：2026-12-28
- 狀態：已採用
- 決定者：使用者本人。原本想在「後處理」看得到、選得到思考程度，確認用意只是要最低、不思考之後，決定不加設定。欄位與重試的細節是實作時選的。

## 背景

模型思考越多，整理越慢；主要模型太慢就會被備援換掉。原本只有 Custom 與 OpenRouter 會要求不思考，其他供應商什麼都不送，由模型或 proxy 決定。

## 決定

不加畫面、不加設定。所有走 AI 整理的請求（主要與備援、兩個快捷鍵、歷史紀錄的重新轉錄）都依端點送出「不思考」欄位：

| 端點                          | 送出                                         | 依據                                                                                                                   |
| ----------------------------- | -------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| Custom、CLI Proxy、Groq       | `reasoning_effort: "none"`                   | [CLIProxyAPI](https://help.router-for.me/configuration/thinking.html)、[Groq](https://console.groq.com/docs/reasoning) |
| OpenRouter                    | `reasoning: {effort: "none", exclude: true}` | [Reasoning Tokens](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens)                                  |
| Anthropic                     | `thinking: {type: "disabled"}`               | [OpenAI SDK 相容](https://platform.claude.com/docs/en/api/openai-sdk)：`reasoning_effort` 會被忽略                     |
| 網址是 DeepSeek               | `thinking: {type: "disabled"}`               | [Thinking Mode](https://api-docs.deepseek.com/guides/thinking_mode)                                                    |
| Gemini，模型名含 `gemini-2.5` | `reasoning_effort: "none"`                   | [Gemini OpenAI 相容](https://ai.google.dev/gemini-api/docs/openai)                                                     |
| Gemini，其他模型              | `reasoning_effort: "minimal"`                | 同上：Gemini 3 與 4 關不掉，`minimal` 是最低程度                                                                       |

Apple Intelligence 不經過這條路。使用者自己加的請求參數寫了怎麼思考時，Atype 不送上表的欄位（[ADR 0006](0006-own-request-parameters.md)）。

端點回 400 或 422 時照舊拿掉欄位再試一次；重試成功就記住這個網址和模型，重開 App 前不再送。畫面上不顯示任何訊息。

## 限制

- Atype 沒辦法強迫模型不思考：有些 proxy 或模型收到了還是會思考，而且不回錯誤。
- 有些模型不收這個欄位（例如一些較新的 Claude、Groq 上多數模型）：每次開 App 後第一次多一個被拒絕的請求。重試若超過時間預算就沒有記住，下一次照舊先帶欄位。
- 其他原因的 400 也會多試一次。
