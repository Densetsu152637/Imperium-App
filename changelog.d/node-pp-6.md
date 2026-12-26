---
section: Added
---

- Auto mode has a second version, off until you choose it ("Auto-mode version" in Settings > Permissions, `permissions.auto.classifier = "v2"`). It refuses a risky call instead of asking you, tells the agent why and lets it carry on; it asks you again after 3 refusals in a row or 20 in a session. In this version edits inside the working folders run without the classifier, broad allow rules wait until the session leaves Auto, and you can change the rules it judges by in your `config.toml`. `imperium auto-mode defaults` and `imperium auto-mode config` print them.
