# SET-16: Imperium Cloud balance, caps and alert

Persona: user who pays for hosted models and wants to watch and limit the spending.
Goal: read the balance and spend, set local caps, add credit and get a low-balance notice.
Entry state: desktop app, Settings open.
Preconditions: the fake gateway or a test account.
Replaces: none.

Steps

| # | Intent | Action | Expected visible result |
| 0 | Look, signed out | Settings, then "Imperium Cloud" (group "Account") | Three lines on what an account gives, "Everything local works without an account.", buttons "Create account" and "Sign in". While there is no public Cloud address: "Imperium Cloud is not open yet" with the reason, both buttons off, nothing sent |
| 0a | Create or sign in | "Create account" or "Sign in" | One dialog: what is sent and stored ("Accept and continue"), then "Finish in your browser" (Open again, Copy link, Use a code instead, Cancel, the time left), then "Signed in as <email> with <provider>" with "Use this account" or "Do not use it"; only "Use this account" signs in, and "Do not use it", Cancel or closing the app revokes the key. Never a password field. A session on an `imperium:` model shows a "Cloud" badge in its header |
| 0b | A sign-in that does not finish | Decline in the browser, Cancel, a browser that did not open, an expired code, a refused account, no network | The dialog says which, with "Try again" or "Close"; closing it returns focus to the button. Closing the dialog or the app cancels a waiting sign-in |
| 1 | Open the page signed in | Settings, then "Imperium Cloud" | Account, provider, balance, spend today, this week and this month, cloud caps, data policy, "Top up", security notices, "Open Devices", "Manage account" (the portal: passkeys, sign out everywhere, delete the account) and "Sign out". Every amount starts with `A$` or `US$` |
| 2 | Gateway down | Open the page with the gateway unreachable | "Balance unavailable" with the reason; the local caps still show |
| 3 | Lower a cap | Enter a smaller amount, "Save caps" | Saved without a question |
| 4 | Raise a cap | Enter a larger amount or empty a field, "Save caps" | A "Raise the spending cap?" question; saved only after "Raise" |
| 5 | Add credit | "Top up" | The portal's top-up page opens in the system browser |
| 6 | Alert | Enter an amount above the balance | Within five minutes one system notification; no second one until the balance has risen above the amount. An empty field turns it off |
| 7 | CLI | `imperium cloud status` | The same balance, spend and caps |
| 8 | Sign out | "Sign out" and confirm | The page shows the signed-out text and its two buttons; with the gateway unreachable it also says "Signed out here. The key is revoked when the gateway can be reached." until it is |
