# aftercut

<p align="center">
  <img src="assets/icon.png" width="128" height="128" alt="aftercut icon: a lit candle on a dark tile">
</p>

The power went out while your computer was writing files. Most are fine. A few are now empty, cut short or full of zeros, and you find out weeks later. aftercut finds them now.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/window-dark.png">
  <img src="docs/pictures/window-light.png" width="700" alt="The aftercut window after a check: 3 damaged files and 1 suspect file, each with what is wrong, its path and how to get it back. One of them has an Arabic name.">
</picture>

```
aftercut              # check your home folder around the latest cut
aftercut list         # power cuts and crashes the journal remembers
aftercut gui          # the same, in a window
aftercut ~/work --minutes 60 --cut 2
```

```
DAMAGED  /home/me/.config/app/settings.json
         the JSON stops in the middle
         An older copy exists: /home/me/.config/app/settings.json.bak
```

It only reads. It never repairs, moves or deletes anything.

## Install

Download it from [Releases](https://github.com/Kiojeen/aftercut/releases), or build it with `cargo install --path .`

## How it works

1. The systemd journal shows which boots ended without a shutdown. That includes crashes and hard resets.
2. Only files last written around that moment are checked. The window runs from 10 minutes before the last log entry to 5 minutes after it, because the journal itself can lose its last 5 minutes.
3. Each file is checked by its own format:

| Kind | Check |
|---|---|
| Git repositories | object hashes, branch pointers, index and pack checksums |
| SQLite databases | `quick_check`, on a temporary copy |
| JSON, JSONL, TOML | parsed (comments and trailing commas are fine) |
| ZIP, DOCX, XLSX, APK, JAR, GZIP | every checksum inside |
| PNG, JPEG, PDF | the end of the file is present |
| Source code and other text | blocks of zeros |

**DAMAGED** means a check failed. **suspect** means odd but possibly innocent, like an empty text file. Other kinds of files are counted as "cannot judge" and listed with `--verbose`.

Caches, `node_modules` and build output are skipped unless you pass `--all`.

## Check automatically at login

```
cargo install --path .
cp contrib/aftercut.service ~/.config/systemd/user/
systemctl --user enable aftercut.service
```

After a cut you get one notification with the result.

## Limits

- Linux with systemd. Without it, give the time yourself with `--since` and `--until`.
- Your user must be able to read the system journal (on Arch, be in the `wheel` group).
- A file saved again after the restart is not checked.
- A text file that lost its last lines cleanly looks normal, so it is not reported.

## Licence

[MIT](LICENSE).
