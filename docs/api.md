# API use

GitHub allows 5000 GraphQL points an hour. lgtm uses a small part of that and caches everything in a local SQLite file.

## Syncing the list

- The first frame comes from the cache. lgtm syncs at startup only when the cache is more than two minutes old.
- After that it syncs on `r`, at most once every 10 seconds, and in the background every 5 minutes. Background syncs pause after the terminal has been unfocused for a minute.
- A sync is two GraphQL searches run side by side, your PRs and the PRs awaiting your review. Together they cost about 6 points.

## Opening a PR

- A PR's description, comments, threads and checks cost one point. Its file list is one REST request.
- Both are cached and shown at once the next time.
- They are fetched again when the PR gets new commits. Otherwise they are fetched again only when they are more than two minutes old and the list shows an edit or running checks.
- The preview shows each PR's saved copy at once. It also fetches the two PRs above and below the cursor ahead of time, one at a time, and only when there is no copy for their latest commit.
- File contents for difft are cached by commit, so each file is fetched once.

## Staying inside the limit

- When less than 10% of the hour's points are left, background syncs happen four times less often.
- Below 100 points, lgtm waits for the reset.
- Failed requests back off exponentially, up to 15 minutes.
