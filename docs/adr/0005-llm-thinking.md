# ADR 0005：AI 整理的「思考」程度（Mac）

- 日期：2026-12-28
- 狀態：已採用
- 決定者：使用者本人提出需求：在「後處理」選模型的地方看不到、也選不了模型回答前要思考多少。選項、預設值與其他細節是實作時選的，沒有逐項問過。

## 背景

模型思考越多，整理越慢；主要模型太慢就會被備援換掉。原本只有 Custom 與 OpenRouter 會送出「關閉思考」的欄位，其他供應商什麼都不送，由模型或 proxy 決定，設定畫面上完全看不到。

## 決定

1. 「後處理」的模型下面多一個「思考」：**模型預設／關閉／低／中／高**。備援模型有自己的一個。Apple Intelligence 沒有這個控制。
2. 按**角色（主要、備援）和供應商**分開存在 `atype.json` 的 `llm_thinking`，換供應商不會帶錯的值過去。
3. **沒選過就和以前一樣**：Custom、OpenRouter 是「關閉」，其他是「模型預設」。讀不懂的值當成沒選過，檔案裡其他設定照舊。
4. 「模型預設」不送任何欄位。
5. 只列端點收得下的程度，送出的欄位如下：

   | 供應商（端點）  | 可選                   | 關閉                                         | 低／中／高                           | 依據                                                                                                                                                                                                                                       |
   | --------------- | ---------------------- | -------------------------------------------- | ------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
   | Gemini          | 全部                   | `reasoning_effort: "none"`                   | `reasoning_effort`                   | [Gemini OpenAI 相容](https://ai.google.dev/gemini-api/docs/openai)：`none` 只有 2.5 系列收，3、4 系列關不掉                                                                                                                                |
   | Anthropic       | 模型預設、關閉         | `thinking: {"type": "disabled"}`             | 不提供                               | [OpenAI SDK 相容](https://platform.claude.com/docs/en/api/openai-sdk)：`reasoning_effort` 會被忽略；[各模型的 `thinking`](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration)：有些模型拒絕 `disabled` |
   | Groq            | 全部                   | `reasoning_effort: "none"`                   | `reasoning_effort`                   | [Groq Reasoning](https://console.groq.com/docs/reasoning)：收哪些值看模型                                                                                                                                                                  |
   | CLI Proxy       | 全部                   | `reasoning_effort: "none"`                   | `reasoning_effort`                   | [CLIProxyAPI Thinking](https://help.router-for.me/configuration/thinking.html)、[原始碼](https://github.com/router-for-me/CLIProxyAPI/tree/main/internal/thinking)                                                                         |
   | Custom          | 全部                   | `reasoning_effort: "none"`                   | `reasoning_effort`                   | 常見的 OpenAI 欄位，例如 [Ollama](https://docs.ollama.com/api/openai-compatibility)                                                                                                                                                        |
   | OpenRouter      | 全部                   | `reasoning: {effort: "none", exclude: true}` | `reasoning: {effort, exclude: true}` | [Reasoning Tokens](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens)                                                                                                                                                      |
   | 網址是 DeepSeek | 模型預設、關閉、低、高 | `thinking: {"type": "disabled"}`             | `reasoning_effort`                   | [Thinking Mode](https://api-docs.deepseek.com/guides/thinking_mode)：沒有自己的「中」（`medium` 會當成 `high`）                                                                                                                            |

6. **端點拒絕時**（400 或 422）照舊去掉欄位再試一次。重試成功就記住「這個網址、這個模型、這個程度」不收，之後直接不帶欄位，並在控制旁顯示一行「這個模型不接受這個設定」。換一個程度會重新試。只記在記憶體，重開 App 就忘掉。
7. 改這個設定和改其他備援設定一樣，回到先問主要模型（ADR 0003 第 4 點）。備援順序、等多久、時間預算、歷史紀錄都不變。

## 限制

- **Atype 沒辦法強迫模型不思考**：proxy 或模型收到「關閉」還是可能思考。例如 CLIProxyAPI 遇到關不掉的模型會改用最低的程度，遇到不支援思考的模型會直接拿掉欄位，兩種都不會回錯誤，所以畫面上也不會有提示。
- 拒絕後的重試如果超過時間預算，就沒有機會確認是哪個欄位的問題：不記住、不提示，下一次照舊先帶欄位。

## 沒選的方案

- **每個熱鍵或每種 AI 風格各設一個程度**：需求只是看得到、選得到；需要分開再加。
- **用「最低」代替收不下的「關閉」**（Gemini 3 的 `minimal`）：畫面寫關閉、實際送別的，不如照實說這個模型不接受。
- **給 Anthropic 低／中／高**（用 `thinking.budget_tokens`）：相容端點在新模型上會改成自動思考、忽略數字，三個選項會是同一件事。
- **放進 Handy 的 `AppSettings`**：Atype 的新設定一律放 `atype.json`。
