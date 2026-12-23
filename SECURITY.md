# Security

PartSlide runs as administrator and writes to disks, so problems matter.

Please report a vulnerability privately with GitHub's **Report a vulnerability** button (Security tab), not
in a public issue. A bug that can lose data counts as one. Only the latest release is supported.

PartSlide has not been audited. It makes no network connections and collects nothing.

Of special interest:

- a way for a normal user to influence what PartSlide does when an administrator runs it
  (journal, program lookup, module lookup)
- a crafted disk image that gets past the checks in `gpt.rs`, `ntfs.rs` or `journal.rs`
- a sequence of failures after which a move can no longer be finished
