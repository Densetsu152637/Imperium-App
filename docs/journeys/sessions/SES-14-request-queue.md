# SES-14: See and settle the requests of a session

The desktop app is connected to Imperium Core, "Request queue" (Settings, Sessions) is on, and a session is open.

| Step | Intent | Action | Expected result |
| --- | --- | --- | --- |
| 1 | Ask for several things | Send a message with a list of five points | "Requests 0 of 5 done" shows above the composer, closed. |
| 2 | See them | Open the line | Five requests in your words, each with its state. |
| 3 | Watch | Let the agent work | The count follows as it settles them. A turn that would end over one is reminded, at most twice. |
| 4 | Settle one yourself | "Mark request done", or "Reopen request" on a done one | The state and count change, and the change is announced. |
| 5 | Correct one | "Change the request's words", edit, Enter | The new words show. Escape keeps the old ones. |
| 6 | Remove one | "Drop request" | It leaves the list; focus moves to the next request, or the one before. |
| 7 | Add one | Type in "Add a request", Enter | It is listed as open. |
| 8 | Look from elsewhere | Switch to another session | The row of the one with open requests says how many, such as "2 open". |

## Plain lists under headings

Repeat steps 1 and 2 in a fresh session with this message. Expect five requests, two under
"Models:" and three under "Session:". Each request keeps its heading. The opening line gives
context to all five. The example prompt stays with the report about auto mode.

~~~text
A few improvements:

Models:

Show download sizes
Add a pause button

Session:

Keep my draft
Auto mode still asks for approval:
Allow run node check.js?
Show the working folder
~~~

Introduce the list with "Improvements:", "Changes:" or "Requests:" on its own line.
You can prefix it with "A few", "Some" or "Several". Use at least two short headings
ending in a colon. Without an announcement, a report with "Expected:" and "Actual:"
stays together. A preamble saying "No action needed" or "Hold off" also keeps the list together.
Put each request on its own line and indent any continuation. Bullets and numbering also
work for a single list.

## Error cases

- A change the daemon refuses is shown as an alert and nothing changes.
- A session with a single answered message shows no line.
- An archived or imported session shows no line.

## Accessibility and variants

Every control is a button or a field with a name and works by keyboard; changes are read out. The list scrolls on
its own and wraps long words, down to a 400 px window. With the setting off, nothing new is recorded or held back.

## What changed

The request queue is new. The session list counts a session's open requests.

2026-12-29. Steps 1 and 2 now cover lists without bullets under multiple headings.
