---
"@agent-wechat/client-ui": patch
---

Keep sending and retrying messages responsive during chat history sync. The client saves pending send receipts before submitting messages without waiting for unrelated history or media downloads.
