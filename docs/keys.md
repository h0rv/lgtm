# Keys

Press `?` in lgtm to see these keys and what the list badges mean.

## The list

![The list](list.png)

| Key | Action |
| --- | --- |
| `j` `k` `↑` `↓`, `g` `G`, `^d` `^u` | move |
| `h` `l` `←` `→` | step out or in a stack of PRs; `l` on a single PR opens it |
| `[` `]` | previous or next section |
| `-` `=` | collapse or expand every section |
| `1`–`9`, `Tab` `S-Tab` | switch tab |
| `Enter` | open the PR; on a section header, fold it |
| `Space` | select; on a section header, fold it |
| `a` | select everything shown |
| `A` | approve the selection, or the PR under the cursor |
| `M` | merge the PR under the cursor, or add it to the merge queue |
| `o` | open on GitHub |
| `p` | show or hide the preview |
| `{` `}` | scroll the preview |
| `/` | filter by owner, repo, title, author or branch; `Esc` clears |
| `z` | switch between cards and compact rows |
| `r` | refresh |
| `q` | quit |

`A` and `M` ask first. A merge is pinned to the commit you saw, so a later push is never merged unseen.

The mouse works too: click a tab, a row or a section header, click the left edge of a row to select it, and scroll.

## The PR page

![Overview](overview.png)

| Key | Action |
| --- | --- |
| `1` `2` `3`, `Tab` | Overview, Files, Checks ([screenshot](checks.png)) |
| `j` `k` `^d` `^u` `g` `G` | scroll; on Files, move the line cursor |
| `J` `K` | next or previous PR |
| `e` | on Overview, expand or fold the description and long comments |
| `o` | open on GitHub: the PR, the files tab, or the selected check |
| `r` | reload |
| `Esc` `q` `h` | back to the list |

## Files

![Files](files.png)

Every changed file is in one scroll. The list on the left jumps between them: `◆2` means two open threads, `✓` viewed, and `•` changed since you viewed it.

| Key | Action |
| --- | --- |
| `[` `]` | previous or next file |
| `m` | mark the file viewed on GitHub, fold it and go to the next one; again to undo |
| `Enter` on a file header | fold or unfold the file |
| `s` | switch between split and inline |
| `d` | switch the diff engine: native, delta, difft |
| `L` | set the language for this file |

## Reviewing

| Key | Action |
| --- | --- |
| `v` `V` | start or end a selection; dragging the mouse also selects |
| `c` `Enter` | comment on the selected lines, or edit the draft under the cursor |
| `n` | add a note: like a comment, but it stays local and only goes into exports |
| `x` | delete the draft under the cursor |
| `R` | reply to the thread under the cursor |
| `T` | resolve or reopen the thread under the cursor |
| `S` | submit the review: `a` approve, `r` request changes, `c` comment |
| `X` | export your drafts, notes and the open threads as Markdown and JSON |

Drafts are saved locally and survive restarts. `S` posts them all as one review. Replies and resolves post at once.

## The comment editor

![The comment editor](comment.png)

Comments, replies and review summaries open in an editor box. It uses Vim keys; set `vim = false` in the config for plain keys.

| Key | Action |
| --- | --- |
| `Ctrl-S` | save; in normal mode `Enter` also saves |
| `Esc` | leave insert mode, then cancel |
| `Ctrl-G` | insert the selected lines as a GitHub suggestion |
| `Ctrl-E` | finish in `$VISUAL` or `$EDITOR` |
| `i` `a` `I` `A` `o` `O` | insert |
| `h` `j` `k` `l` `w` `b` `0` `$` `gg` `G` | move |
| `x` `D` `dd` | delete |
