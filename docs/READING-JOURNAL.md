# Local reading activity

The reading journal is device-local. Reading is measured only while the reader is in the foreground and shows a decoded page; an HTTP download, a chapter list, or an app left in the background is not reading time. Duration uses a monotonic clock. Calendar dates follow the system's local time zone, with a split at local midnight. Long intervals without a tick or a clock discontinuity are dropped, not added to a guessed total.

Each day's page counter is the number of distinct logical chapter/page pairs displayed, not the number of taps, decoded texture slices, or paints. Panning, rotating, revisiting, and restarting do not duplicate that day's page count. A page left on screen across midnight is not two new pages. A completion counts only when the complete chapter is recorded as read. Incognito suppresses time, pages, chapter completions and history. Once a reader session has been private, turning the switch off cannot retroactively expose that session; the next normal open starts a fresh nonprivate session.

History is at most 200 recent titles, one latest position per title, separate from the resume map. Existing saved positions can seed older installations once. Clearing history preserves resume positions, library and books; it must not repopulate from old positions on the next launch. Daily statistics are independent of clearing history. Portable v2 backup support for reading history and statistics is a separate compatibility surface and should not be inferred simply from having a local journal.

## Checks for the APK builder (not performed on the device here)

- Open a known local book, wait at least ten seconds, use Home and leave it in the background. Resume: background time must not appear in today's count. Do the same with a locked screen and a slow-to-decode page.
- Read pages 1, 2, 1, restart and open page 2: two distinct pages for the day, not four. Toggle incognito in the middle of a chapter; the private portion must not surface after restarting or after turning the switch off.
- Clear the history, restart, and check that the reading position can still resume without the old history entries returning.
