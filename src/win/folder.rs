//! Space on another disk: a folder moves there and a link stays in the old place. Programs keep
//! finding their files, and no partition changes.

use super::tools;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, symlink_dir};
use std::path::{Component, Path, PathBuf, Prefix};

type Result<T> = std::result::Result<T, String>;
pub const HOME: &str = "PartSlide folders";
/// Link, encrypted, offline, or only in the cloud. Copies of these would not be the same thing.
const SPECIAL: u32 = 0x400 | 0x4000 | 0x1000 | 0x4_0000 | 0x40_0000;

/// A folder that was moved, and where its link is.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Moved {
    pub link: PathBuf,
    pub folder: PathBuf,
}

/// The drive letter and the lowercase names of a plain `C:\...` path.
fn parts(path: &Path) -> Option<(char, Vec<String>)> {
    let mut all = path.components();
    let Some(Component::Prefix(p)) = all.next() else { return None };
    let Prefix::Disk(letter) = p.kind() else { return None };
    if all.next() != Some(Component::RootDir) {
        return None;
    }
    let names = all.map(|c| match c {
        Component::Normal(n) => n.to_str().map(str::to_lowercase),
        _ => None,
    });
    Some((letter.to_ascii_uppercase() as char, names.collect::<Option<_>>()?))
}

/// Folders that Windows needs, or that hold everything else, stay where they are.
pub fn may_move(path: &Path) -> bool {
    let Some((_, names)) = parts(path) else { return false };
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let odd = |n: &&str| n.starts_with('$') || n.contains(".partslide-") || n.ends_with(['.', ' ']);
    if names.iter().any(odd) {
        return false;
    }
    let system = |n: &str| n.starts_with("windows") || n.starts_with("microsoft") || n.starts_with("common files");
    match names[..] {
        [] | ["windows" | "windows.old" | "recovery" | "boot" | "efi" | "system volume information", ..] => false,
        ["config.msi" | "msocache" | "documents and settings" | "perflogs" | "partslide folders", ..] => false,
        ["program files" | "program files (x86)" | "programdata", ref rest @ ..] => {
            rest.first().is_some_and(|n| !system(n) && !["partslide", "package cache", "packages"].contains(n))
        }
        ["users", _, "appdata", _, name, ..] => !system(name) && !["packages", "temp"].contains(&name),
        ["users", _, name, ..] => name != "appdata",
        ["users", ..] => false,
        _ => true,
    }
}

/// Bytes in a folder. With `strict`, anything that cannot be copied one to one is an error.
fn measure(dir: &Path, strict: bool) -> io::Result<u64> {
    let mut sum = 0;
    let entries = match fs::read_dir(dir) {
        Err(_) if !strict => return Ok(0),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.file_attributes() & SPECIAL != 0 {
            if strict {
                let what = format!("{} is a link, encrypted, or stored online", entry.path().display());
                return Err(io::Error::other(what));
            }
        } else if meta.is_dir() {
            sum += measure(&entry.path(), strict)?;
        } else {
            sum += meta.len();
        }
    }
    Ok(sum)
}

/// The largest folders of a drive that may move, largest first.
pub fn largest(letter: char) -> Vec<(PathBuf, u64)> {
    let list = |p: &Path| -> Vec<PathBuf> {
        let dirs = fs::read_dir(p).into_iter().flatten().flatten();
        dirs.filter(|e| e.metadata().is_ok_and(|m| m.is_dir() && m.file_attributes() & SPECIAL == 0))
            .map(|e| e.path())
            .collect()
    };
    let root = PathBuf::from(format!("{letter}:\\"));
    let mut found = list(&root);
    for shared in ["Program Files", "Program Files (x86)", "ProgramData"] {
        found.extend(list(&root.join(shared)));
    }
    for user in list(&root.join("Users")) {
        found.extend(list(&user));
        for kind in ["Local", "Roaming", "LocalLow"] {
            found.extend(list(&user.join("AppData").join(kind)));
        }
    }
    let mut found: Vec<_> = found
        .into_iter()
        .filter(|p| may_move(p))
        .map(|p| (measure(&p, false).unwrap_or(0), p))
        .filter(|f| f.0 >= 200 << 20)
        .map(|(size, p)| (p, size))
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.1));
    found.truncate(12);
    found
}

fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut x, mut y) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(b.read(&mut y)? == 0);
        }
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// Compares two folders. `content` reads every byte, otherwise size and time have to match.
fn compare(a: &Path, b: &Path, content: bool, seen: &mut dyn FnMut(u64)) -> io::Result<()> {
    let differ = |p: &Path| Err(io::Error::other(format!("{} is not the same in the copy", p.display())));
    let mut count = 0;
    for entry in fs::read_dir(a)? {
        let entry = entry?;
        count += 1;
        let (path, other, meta) = (entry.path(), b.join(entry.file_name()), entry.metadata()?);
        let Ok(twin) = fs::symlink_metadata(&other) else { return differ(&path) };
        if meta.is_dir() && twin.is_dir() {
            compare(&path, &other, content, seen)?;
        } else if meta.is_dir() || twin.is_dir() || meta.len() != twin.len() {
            return differ(&path);
        } else if content {
            if !same_file(&path, &other)? {
                return differ(&path);
            }
            seen(meta.len());
        } else if meta.last_write_time() != twin.last_write_time() {
            return differ(&path);
        }
    }
    if fs::read_dir(b)?.count() != count { differ(b) } else { Ok(()) }
}

/// Puts a checked copy of `from` at `to`, which must not exist yet. `from` is only read.
fn copy(from: &Path, to: &Path, say: &mut dyn FnMut(String)) -> Result<()> {
    let size = measure(from, true).map_err(|e| format!("this folder cannot be moved: {e}"))?;
    let human = crate::layout::human;
    let letter = parts(to).ok_or("not a drive")?.0;
    let free = tools::free_space(letter).map_err(|e| e.to_string())?;
    if free < size + size / 50 + (1 << 30) {
        return Err(format!("{letter}: has {} free, and this needs {} and 1 GB to spare", human(free), human(size)));
    }
    fs::create_dir(to).map_err(|e| format!("cannot create {}: {e}", to.display()))?;
    say(format!("Copying {}", human(size)));
    let mut done = 0;
    let result = tools::robocopy(from, to).and_then(|()| {
        compare(from, to, true, &mut |n| {
            done += n;
            say(format!("Comparing every file, {} of {}", human(done), human(size)));
        })
    });
    result.map_err(|e| {
        let _ = fs::remove_dir_all(to);
        format!("nothing was moved: {e}")
    })
}

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// Moves a folder to another drive and leaves a link. The original is deleted last, after the copy
/// was compared and the link opened.
pub fn move_out(from: &Path, to: char, say: &mut dyn FnMut(String)) -> Result<Moved> {
    let (letter, _) = parts(from).ok_or("that is not a folder on a drive")?;
    let meta = fs::symlink_metadata(from).map_err(|e| format!("cannot open that folder: {e}"))?;
    if !meta.is_dir() || meta.file_attributes() & SPECIAL != 0 || !may_move(from) {
        return Err("Windows needs this folder where it is, or it is not a normal folder".into());
    }
    // A link further up would mean that this is a different place than it seems.
    if from.ancestors().any(|p| fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & 0x400 != 0)) {
        return Err("this folder is behind a link".into());
    }
    if letter == to.to_ascii_uppercase() {
        return Err("choose another drive".into());
    }
    let home = PathBuf::from(format!("{to}:\\{HOME}"));
    fs::create_dir_all(&home).map_err(|e| format!("cannot write to {to}: {e}"))?;
    let name = from.file_name().and_then(|n| n.to_str()).ok_or("this name is not supported")?;
    let free = |n: &String| !home.join(n).exists() && !home.join(format!("{n}.json")).exists();
    let name = std::iter::once(name.to_owned()).chain((2..100).map(|i| format!("{name} {i}"))).find(free);
    let folder = home.join(name.ok_or("there are too many folders with this name")?);
    copy(from, &folder, say)?;
    say("Swapping the folder for a link".into());
    let old = beside(from, ".partslide-old");
    let drop_copy = |why: String| {
        let _ = fs::remove_dir_all(&folder);
        why
    };
    // Windows refuses this while a program has a file open in there, so nothing changes afterwards.
    fs::rename(from, &old)
        .map_err(|e| drop_copy(format!("a program is using this folder, close it and try again ({e})")))?;
    let moved = Moved { link: from.into(), folder: folder.clone() };
    let linked = compare(&old, &folder, false, &mut |_| {})
        .and_then(|()| fs::write(beside(&folder, ".json"), serde_json::to_vec(&moved)?))
        .and_then(|()| symlink_dir(&folder, from))
        .and_then(|()| fs::read_dir(from).map(drop));
    if let Err(e) = linked {
        let _ = fs::remove_dir(from);
        fs::rename(&old, from).map_err(|e| format!("your files are in {}: {e}", old.display()))?;
        let _ = fs::remove_file(beside(&folder, ".json"));
        return Err(drop_copy(format!("nothing was moved: {e}")));
    }
    say("Deleting the original".into());
    fs::remove_dir_all(&old)
        .map_err(|e| format!("it works from {to}: now, but {} could not be deleted: {e}", old.display()))?;
    Ok(moved)
}

/// Folders that were moved to this drive and whose link still leads there.
pub fn list_moved(letter: char) -> Vec<Moved> {
    let files = fs::read_dir(format!("{letter}:\\{HOME}")).into_iter().flatten().flatten().map(|e| e.path());
    files
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| {
            serde_json::from_slice::<Moved>(&fs::read(&p).ok()?).ok().filter(|m| beside(&m.folder, ".json") == p)
        })
        .filter(|m| may_move(&m.link) && fs::read_link(&m.link).is_ok_and(|t| t == m.folder))
        .collect()
}

/// Undoes `move_out`.
pub fn bring_back(moved: &Moved, say: &mut dyn FnMut(String)) -> Result<()> {
    let Moved { link, folder } = moved;
    if !may_move(link) || !fs::read_link(link).is_ok_and(|t| t == *folder) {
        return Err("the link has changed".into());
    }
    let new = beside(link, ".partslide-new");
    copy(folder, &new, say)?;
    let old = beside(folder, ".partslide-old");
    fs::rename(folder, &old).map_err(|e| {
        let _ = fs::remove_dir_all(&new);
        format!("a program is using this folder, close it and try again ({e})")
    })?;
    let swapped = compare(&old, &new, false, &mut |_| {})
        .and_then(|()| fs::remove_dir(link))
        .and_then(|()| fs::rename(&new, link));
    if let Err(e) = swapped {
        fs::rename(&old, folder).map_err(|e| format!("your files are in {}: {e}", old.display()))?;
        if !link.exists() {
            let _ = symlink_dir(folder, link);
        }
        let _ = fs::remove_dir_all(&new);
        return Err(format!("nothing was moved: {e}"));
    }
    let _ = fs::remove_file(beside(folder, ".json"));
    fs::remove_dir_all(&old).map_err(|e| format!("it is back, but {} could not be deleted: {e}", old.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_that_windows_needs_stay() {
        for p in [
            r"C:\",
            r"C:\Windows\System32",
            r"C:\Users",
            r"C:\Users\me",
            r"C:\Users\me\AppData",
            "Games",
            r"\\pc\x",
            r"C:\Users\me\AppData\Local\Microsoft\x",
            r"C:\Program Files",
            r"C:\Program Files\WindowsApps",
            r"C:\a\..\Windows",
            r"C:\ProgramData\Microsoft",
            r"C:\$Recycle.Bin",
            r"C:\Program Files\PartSlide\state",
            r"C:\windows.",
            r"C:x",
        ] {
            assert!(!may_move(Path::new(p)), "{p}");
        }
        for p in
            [r"C:\Games", r"D:\a\b", r"C:\Users\me\Videos", r"C:\Program Files\Steam", r"C:\Users\me\AppData\Local\npm"]
        {
            assert!(may_move(Path::new(p)), "{p}");
        }
    }

    /// Really moves a folder and changes the page file setting, so it runs only on a throwaway CI
    /// machine: PARTSLIDE_TEST_TO is the letter of an empty virtual disk there.
    #[test]
    #[ignore]
    fn a_folder_goes_and_comes_back() {
        assert!(std::env::var("GITHUB_ACTIONS").is_ok(), "only for a throwaway CI machine");
        let to = std::env::var("PARTSLIDE_TEST_TO").unwrap().chars().next().unwrap();
        let from = PathBuf::from(r"C:\partslide test\My games");
        fs::create_dir_all(from.join(r"a b\empty")).unwrap();
        for (name, len) in [("big.bin", 40 << 20), (r"a b\small.txt", 5), (r"a b\none", 0), ("ünïcode.txt", 9)] {
            let bytes: Vec<u8> = (0..len as u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
            fs::write(from.join(name), bytes).unwrap();
        }
        let mut perms = fs::metadata(from.join("big.bin")).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(from.join("big.bin"), perms).unwrap();
        let twin = PathBuf::from(r"C:\partslide test\twin");
        tools::robocopy(&from, &twin).unwrap();
        let same = |a: &Path| compare(a, &twin, true, &mut |_| {}).unwrap();
        let quiet = &mut |_: String| {};

        // A file that a program holds open stops everything, and nothing is left behind.
        let held = File::open(from.join(r"a b\small.txt")).unwrap();
        assert!(move_out(&from, to, quiet).is_err());
        drop(held);
        same(&from);
        assert_eq!(fs::read_dir(format!("{to}:\\{HOME}")).unwrap().count(), 0);

        let moved = move_out(&from, to, quiet).unwrap();
        assert_eq!(fs::read_link(&from).unwrap(), moved.folder);
        assert_eq!(moved.folder, PathBuf::from(format!("{to}:\\{HOME}\\My games")));
        same(&from);
        same(&moved.folder);
        assert!(!beside(&from, ".partslide-old").exists());
        assert!(move_out(&from, to, quiet).is_err(), "a link is not moved again");
        let listed = list_moved(to);
        assert_eq!(listed.len(), 1);

        bring_back(&listed[0], quiet).unwrap();
        assert!(!fs::symlink_metadata(&from).unwrap().is_symlink());
        same(&from);
        assert!(!moved.folder.exists() && list_moved(to).is_empty());

        tools::move_page_file('C', to).unwrap();
        let key = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";
        let out = std::process::Command::new("reg.exe").args(["query", key, "/v", "PagingFiles"]).output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            out.contains(&format!("{to}:\\pagefile.sys 0 0")) && !out.contains("?:") && !out.contains("C:"),
            "{out}"
        );
        println!("page files {:?}, health {:?}", tools::page_files(), tools::health().unwrap());
    }
}
