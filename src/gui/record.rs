//! Lets the real window click through a job by itself and pipes what it shows to ffmpeg.
//! Used once per demo video, on a virtual disk (see tools/record-demo.ps1).

use super::{App, Confirm};
use eframe::egui;
use partslide::layout::MIB;
use partslide::plan::Source;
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

pub fn drive(app: &mut App, ctx: &egui::Context) {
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
            if let Some(i) = app.disks.iter().position(|d| d.is_virtual && d.blocked.is_none()) {
                app.disk = i;
            }
            app.scan.is_none() && app.disks.get(app.disk).is_some_and(|d| d.is_virtual) && t > 2.5
        }
        1 | 2 => {
            let parts: Vec<_> = app.disks[app.disk].table.iter().flat_map(|t| &t.entries).map(|e| e.id).collect();
            let parts: Vec<_> = parts.into_iter().filter(|id| app.disks[app.disk].volumes.contains_key(id)).collect();
            app.receiver = parts.first().copied();
            if r.scene == 2 {
                app.source = parts.last().map(|id| Source::Partition(*id));
            }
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
