# Contributing

Bug reports are the most useful contribution right now, above all from disks with unusual layouts.
Please include the output of `partslide-cli list` and say what you expected. Remove anything private.

## Before you send code

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

For changes to moving, resizing or the partition table, also run the end-to-end tests from a PowerShell
window that was started as administrator. They create their own VHDX files and touch no other disk.

```powershell
cargo build --release
.\tests\e2e.ps1 -Exe target\release\partslide-cli.exe -Work D:\some\empty\folder
```

## Rules

- **Never test on a real disk.** Tests must not pass `--real-disk`.
- A change to `mover.rs` needs a test that fails without it. The simulated disk there drops unflushed
  writes, tears sectors apart and stops at every operation; use it.
- `unsafe` stays in `src/win/sys.rs`, with a `SAFETY` comment.
- New features have to help with moving free space. Other disk tools exist, see [the design notes](docs/DESIGN.md).
