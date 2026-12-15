# Config

The config file is `~/.config/lgtm/config.toml`, or `config.toml` under `$XDG_CONFIG_HOME/lgtm`. Every key is optional.

```toml
density = "comfy"       # or "compact"; `z` switches at runtime
key_hints = true        # key hints at the bottom
vim = true              # Vim keys in the comment editor
images = "auto"         # or "blocks" or "off"
default_tab = "acme"    # tab to open on; any tab label, case ignored

# Tabs: All, then your own tabs, then one tab per repo owner.
owner_tabs = true       # false hides the automatic owner tabs
owner_tab_min = 2       # owners with fewer PRs go into an "Other" tab
orgs = ["acme"]         # shorthand for a tab matching acme/*

# Section order. Leave a section out to hide it.
sections = ["needs_review", "team_review", "attention", "ready", "waiting", "drafts"]
collapsed = ["drafts"]

[[tabs]]
name = "infra"
repos = ["acme/*terraform*", "acme/devops-*"]   # owner/name, * is a wildcard

[[tabs]]
name = "oss"
repos = ["*/*"]
exclude = ["acme/*", "me/*"]

[refresh]
interval_secs = 300   # background refresh; at least 60

[github]
api_url = "https://api.github.com"   # or https://ghe.example.com/api/v3

[diff]
engine = "native"     # or "delta" or "difft"; `d` switches at runtime
split = false         # side by side; `s` switches at runtime

[diff.languages]      # force a language by path glob
"*.tpl" = "go"
"charts/**/*.yaml" = "yaml"

[clones]              # local clones that difft reads with `git show`
"acme/web" = "~/code/web"
```

## Diff engines

- **native** highlights GitHub's patch with bundled syntaxes and your terminal's 16 colors. Commenting always uses it, because it knows the line numbers.
- **delta** renders the same patch with your delta config.
- **difft** compares whole files. It reads them from a local clone listed under `[clones]`. Without one, it fetches each file at the merge base and at the head, two requests per file.

## Images

Images in a description are drawn in place with the Kitty, iTerm2 or Sixel graphics protocol when the terminal supports one, and as colored blocks otherwise. They are fetched from the signed links in GitHub's rendered HTML, so your token is never sent to an image host.
