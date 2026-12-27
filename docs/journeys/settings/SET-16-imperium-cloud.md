# SET-16: Imperium Cloud balance, caps and alert

Persona: user who pays for hosted models and wants to watch and limit the spending.
Goal: read the balance and spend, set local caps, add credit and get a low-balance notice.
Entry state: desktop app, Settings open.
Preconditions: the fake gateway or a test account.
Replaces: none.

Steps

| # | Intent | Action | Expected visible result |
| 0 | Sign in | "Sign in" on the page, read the disclosure, "Accept and continue" | The browser opens and the page shows its address; after signing in it asks "Signed in as <email> with <provider>. Store the key?"; only "Store key" signs in, "Decline", "Cancel" or closing the app revokes it. A session on an `imperium:` model shows a "Cloud" badge in its header |
| 1 | Open the page | Settings, then "Phone, servers and API", heading "Imperium Cloud" | Account, balance, spend today, this week and this month, cloud caps, data policy. Every amount starts with `A$` or `US$` |
| 2 | Gateway down | Open the page with the gateway unreachable | "Balance unavailable" with the reason; the local caps still show |
| 3 | Lower a cap | Enter a smaller amount, "Save caps" | Saved without a question |
| 4 | Raise a cap | Enter a larger amount or empty a field, "Save caps" | A "Raise the spending cap?" question; saved only after "Raise" |
| 5 | Add credit | "Top up" | The portal's top-up page opens in the system browser |
| 6 | Alert | Enter an amount above the balance | Within five minutes one system notification; no second one until the balance has risen above the amount. An empty field turns it off |
| 7 | CLI | `imperium cloud status` | The same balance, spend and caps |
| 8 | Sign out | "Sign out" and confirm | The page says "Not signed in" |
