---
section: Fixed
---

- A turn no longer ends because the context window is full while something can still give way (#894). Before, a turn of one instruction and many large tool results failed as soon as the summary could not be written. Now tool results give way round by round, the current turn's included; then the oldest messages are dropped for one note that keeps everything you wrote word for word and the list of files; then the newest results are cut to their first lines and the path of a saved copy. Each drop is one chat entry that names its cause and the amount removed.
- Every request leaves room for the reply: 15% of the window, or the local model's reply cap when that is smaller.
- One turn makes at most three summary calls, and stops asking after two that failed or freed too little. A summary call that takes longer than the new setting `harness.summary_timeout_s` (300 seconds) is ended.
- When a model with a smaller window takes over a conversation and no summary can be written, the next turn fits the conversation without one instead of failing.
- A turn that cannot fit even so sends nothing and fails with the new reason `context_blocked` on `turn_failed` (protocol 0.130), which says what is left and what helps.
