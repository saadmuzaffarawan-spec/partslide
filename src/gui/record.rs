//! Lets the real window click through a job by itself and pipes what it shows to ffmpeg.
//! Used once per demo video, on a virtual disk (see tools/record-demo.ps1).

use super::{App, Confirm, Goal, Live, Work};
use eframe::egui;
use partslide::layout::{Entry, GIB, Guid, MIB, TYPE_BASIC, TYPE_EFI, TYPE_MSR, TYPE_RECOVERY, Table};
use partslide::mover::Stage;
use partslide::plan::{DiskInfo, Source, Volume};
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FPS: u32 = 20;

#[derive(Default)]
pub struct Recorder {
    last: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
    ffmpeg: Option<Child>,
    frames: u32,
    begin: Option<Instant>,
    /// Current scene and when it started.
    scene: usize,
    since: Option<Instant>,
    pub press_start: bool,
}

/// Shows one screen with invented disks and saves it, to look at the design without any disk.
/// `PARTSLIDE_SAMPLE` names the screen, `PARTSLIDE_RECORD` the file.
fn sample(app: &mut App, ctx: &egui::Context, screen: &str, out: &str) {
    ctx.request_repaint_after(Duration::from_millis(30));
    app.recorder.frames += 1;
    if app.recorder.frames == 1 {
        app.elevated = screen != "welcome";
        (app.scan, app.asking, app.message) = (None, None, None);
        app.disks = vec![disk(0, "Samsung SSD 980", false), disk(1, "Msft Virtual Disk", true)];
        app.disks[1].blocked = Some("dynamic disks are not supported".into());
        app.suggest();
        for d in &app.disks {
            app.minimum.extend(d.volumes.iter().map(|(id, v)| (*id, Ok(v.free / 4 + 40 * GIB))));
        }
        match screen {
            "confirm" => app.confirm = Some(Confirm { backup: true, real: false, typed: "MO".into() }),
            "blocked" => app.choose_disk(1),
            "paging" => {
                app.page_files = vec!['D'];
                let mut other = disk(2, "Other SSD", false);
                other.volumes.values_mut().filter(|v| v.letter == Some('D')).for_each(|v| v.letter = Some('E'));
                app.disks.push(other);
            }
            "single" => {
                let volumes = app.disks[0].volumes.values_mut();
                volumes.filter(|v| v.letter == Some('D')).for_each(|v| v.fs = "exFAT".into());
                app.choose_disk(0);
            }
            "folder" => {
                app.page = super::more::Page::Folder;
                let names = [r"C:\Users\sam\Videos", r"C:\Program Files\Some Game", r"C:\Users\sam\Downloads"];
                app.more.folders = Some(names.iter().zip([31u64, 18, 6]).map(|(n, s)| (n.into(), s * GIB)).collect());
            }
            "health" => {
                app.page = super::more::Page::Health;
                let h = partslide::win::Health {
                    number: "0".into(),
                    name: "Samsung SSD 980".into(),
                    media: "SSD".into(),
                    health: "Healthy".into(),
                    temperature: Some(41),
                    wear: Some(3),
                    hours: Some(5120),
                    read_errors: Some(0),
                    write_errors: None,
                };
                app.more.health = Some(vec![h]);
            }
            "refused" => {
                let table = app.disks[0].table.as_mut().unwrap();
                table.entries.swap(3, 4);
                let (a, b) = (table.entries[3].len, table.entries[2].start + table.entries[2].len);
                table.entries[3].start = b;
                table.entries[4].start = b + a;
            }
            "work" => {
                let steps = app.disks[0].plan(app.source.unwrap(), app.receiver.unwrap(), 60 * GIB).unwrap();
                let live = Live {
                    step: 1,
                    text: "Move".into(),
                    progress: Some((Stage::Copying, 151 * GIB, 340 * GIB)),
                    since: Instant::now().checked_sub(Duration::from_secs(300)),
                };
                let (tx, done) = std::sync::mpsc::channel();
                std::mem::forget(tx);
                app.goal = Some(Goal { id: app.receiver.unwrap(), name: "C: (Windows)".into(), before: 6 * GIB });
                let steps = app.disks[0].describe(&steps);
                app.work = Some(Work { live: Arc::new(Mutex::new(live)), cancel: Default::default(), done, steps });
            }
            _ => {}
        }
    }
    if app.recorder.frames == 12 {
        let out = out.to_owned();
        ctx.request_screenshot(move |image| {
            let mut ppm = format!("P6\n{} {}\n255\n", image.width(), image.height()).into_bytes();
            ppm.extend(image.pixels().iter().flat_map(|p| [p.r(), p.g(), p.b()]));
            std::fs::write(out, ppm).unwrap();
            std::process::exit(0);
        });
    }
}

fn disk(number: u32, model: &str, is_virtual: bool) -> DiskInfo {
    let parts = [
        (TYPE_EFI, 100 * MIB, "", None, 0),
        (TYPE_MSR, 16 * MIB, "", None, 0),
        (TYPE_BASIC, 120 * GIB, "Windows", Some('C'), 6 * GIB + 700 * MIB),
        (TYPE_BASIC, 340 * GIB, "Games", Some('D'), 212 * GIB),
        (TYPE_RECOVERY, 700 * MIB, "", None, 0),
    ];
    let mut info = DiskInfo { number, model: model.into(), len: 477 * GIB, is_virtual, ..Default::default() };
    let (mut at, mut entries) = (MIB, Vec::new());
    for (i, (kind, len, label, letter, free)) in parts.into_iter().enumerate() {
        let id = Guid([i as u8 + 1 + 16 * number as u8; 16]);
        entries.push(Entry { id, kind, attrs: 0, name: String::new(), start: at, len });
        let windows = letter == Some('C');
        let fs = "NTFS".into();
        info.volumes.insert(id, Volume { letter, label: label.into(), fs, free, windows, ..Default::default() });
        at += len;
    }
    info.table = Some(Table { disk_id: Guid([99; 16]), sector: 512, usable: (MIB, at + MIB), entries });
    info
}

pub fn drive(app: &mut App, ctx: &egui::Context) {
    if let (Ok(screen), Ok(out)) = (std::env::var("PARTSLIDE_SAMPLE"), std::env::var("PARTSLIDE_RECORD")) {
        return sample(app, ctx, &screen, &out);
    }
    let Ok(out) = std::env::var("PARTSLIDE_RECORD") else { return };
    ctx.request_repaint_after(Duration::from_millis(15));
    let slot = app.recorder.last.clone();
    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |image| {
        *slot.lock().unwrap() = Some(image);
    })));
    film(&mut app.recorder, &out);

    let t = app.recorder.since.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
    let r = &mut app.recorder;
    let next = match r.scene {
        0 => {
            // Only ever a virtual disk.
            let found = app.disks.iter().position(|d| d.is_virtual && d.blocked.is_none());
            if let Some(i) = found.filter(|i| *i != app.disk) {
                app.choose_disk(i);
            }
            app.scan.is_none() && app.disks.get(app.disk).is_some_and(|d| d.is_virtual) && t > 2.5
        }
        1 | 2 => {
            let parts: Vec<_> = app.disks[app.disk].table.iter().flat_map(|t| &t.entries).map(|e| e.id).collect();
            let parts: Vec<_> = parts.into_iter().filter(|id| app.disks[app.disk].volumes.contains_key(id)).collect();
            app.receiver = parts.first().copied();
            app.source = parts.last().map(|id| Source::Partition(*id));
            t > 1.8 && (r.scene == 1 || !app.minimum.is_empty())
        }
        3 => {
            let goal = 3 * 1024;
            let eased = 1.0 - (1.0 - (t / 2.5).min(1.0)).powi(3);
            app.amount_mb = 64 + ((goal - 64) as f32 * eased) as u64 / 8 * 8;
            debug_assert!(app.amount_mb * MIB > 0);
            t > 6.0
        }
        4 => {
            let typed: String = "MOVE".chars().take(((t - 2.0).max(0.0) * 3.0) as usize).collect();
            app.confirm = Some(Confirm { backup: t > 1.2, real: false, typed });
            t > 4.2
        }
        5 => {
            r.press_start = true;
            app.work.is_some()
        }
        6 => app.work.is_none() && app.message.is_some() && app.scan.is_none(),
        7 => t > 5.0,
        _ => {
            if let Some(mut f) = r.ffmpeg.take() {
                drop(f.stdin.take());
                let _ = f.wait();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            false
        }
    };
    if next {
        app.recorder.scene += 1;
        app.recorder.since = Some(Instant::now());
        let log = format!("{} {:.2}\n", app.recorder.scene, app.recorder.frames as f32 / FPS as f32);
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{out}.txt"))
            .unwrap()
            .write_all(log.as_bytes());
    }
}

fn film(r: &mut Recorder, out: &str) {
    let Some(image) = r.last.lock().unwrap().clone() else { return };
    let begin = *r.begin.get_or_insert_with(Instant::now);
    if r.scene > 7 {
        return;
    }
    let ffmpeg = r.ffmpeg.get_or_insert_with(|| {
        let size = format!("{}x{}", image.width(), image.height());
        let program = std::env::var("PARTSLIDE_FFMPEG").unwrap();
        Command::new(program)
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &size,
                "-r",
                &FPS.to_string(),
            ])
            .args(["-i", "-", "-c:v", "libx264", "-preset", "ultrafast", "-qp", "0", out])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let due = (begin.elapsed().as_secs_f32() * FPS as f32) as u32;
    let bytes: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
    while r.frames < due {
        ffmpeg.stdin.as_mut().unwrap().write_all(&bytes).unwrap();
        r.frames += 1;
    }
}
