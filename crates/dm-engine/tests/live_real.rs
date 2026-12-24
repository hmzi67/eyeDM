//! A broadcast made on this computer, recorded with the real yt-dlp and ffmpeg. Not part of the
//! usual run: `EYEDM_YTDLP=... EYEDM_FFMPEG=... cargo test -p dm-engine --test live_real -- --ignored`
mod common;
use common::*;
use dm_api::*;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::time::Duration;

struct Show(Child);
impl Drop for Show {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn program(var: &str) -> PathBuf {
    std::env::var_os(var).expect(var).into()
}

/// Serves the files of a folder.
fn serve(dir: PathBuf) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            let mut b = [0; 4096];
            let n = c.read(&mut b).unwrap_or(0);
            let head = String::from_utf8_lossy(&b[..n]).into_owned();
            let name = head.split(' ').nth(1).unwrap_or("/x")[1..].to_string();
            let _ = match fs::read(dir.join(&name)) {
                Ok(data) => {
                    let kind = match name.ends_with("m3u8") {
                        true => "application/vnd.apple.mpegurl",
                        false => "video/mp2t",
                    };
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n",
                        data.len()
                    );
                    c.write_all(head.as_bytes())
                        .and_then(|_| match head.starts_with("HEAD") {
                            true => Ok(()),
                            false => c.write_all(&data),
                        })
                }
                _ => c.write_all(
                    b"HTTP/1.1 404 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ),
            };
        }
    });
    base
}

/// Seconds of film. It must play to its end without a complaint.
fn length(p: &Path) -> f64 {
    let o = Process::new(program("EYEDM_FFMPEG"))
        .args(["-hide_banner", "-i"])
        .arg(p)
        .args(["-map", "0:v", "-map", "0:a", "-f", "null", "-"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success(), "{s}");
    for bad in ["error", "corrupt", "Invalid"] {
        assert!(!s.contains(bad), "{s}");
    }
    let t = s
        .split("Duration: ")
        .nth(1)
        .unwrap()
        .split(',')
        .next()
        .unwrap();
    let t: Vec<f64> = t.split(':').map(|n| n.parse().unwrap()).collect();
    t[0] * 3600.0 + t[1] * 60.0 + t[2]
}

#[test]
#[ignore = "needs the real yt-dlp and ffmpeg"]
fn a_local_broadcast() {
    for kind in ["mpegts", "fmp4"] {
        let r = Rig::new();
        r.close();
        let (tools, media) = (r.dir.path().join("tools"), r.dir.path().join("media"));
        fs::create_dir(&tools).unwrap();
        fs::create_dir(&media).unwrap();
        // A link of our own, so that nothing is ever tidied up beside the real one.
        #[cfg(unix)]
        let exe = {
            let link = tools.join("yt-dlp");
            std::os::unix::fs::symlink(program("EYEDM_YTDLP"), &link).unwrap();
            link
        };
        #[cfg(windows)]
        let exe = {
            let copy = tools.join("yt-dlp.exe");
            fs::copy(program("EYEDM_YTDLP"), &copy).unwrap();
            copy
        };
        *r.video.borrow_mut() = dm_engine::VideoTools {
            yt_dlp: Some(exe),
            ffmpeg: Some(program("EYEDM_FFMPEG")),
            node: Some(tools.join("none")),
        };
        r.open();
        r.settings(|s| s.read_timeout_secs = 20);

        let args = format!(
            "-v error -re -f lavfi -i testsrc=size=320x180:rate=25 -f lavfi -i sine=frequency=440 \
             -t 120 -c:v libx264 -preset ultrafast -g 25 -pix_fmt yuv420p -c:a aac \
             -f hls -hls_time 1 -hls_list_size 5 -hls_flags delete_segments \
             -hls_segment_type {kind} live.m3u8"
        );
        let show = Process::new(program("EYEDM_FFMPEG"))
            .args(args.split_whitespace())
            .current_dir(&media)
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let show = Show(show);
        fs::write(
            media.join("show.m3u8"),
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=320x180,\
             CODECS=\"avc1.42c00d,mp4a.40.2\"\nlive.m3u8\n",
        )
        .unwrap();
        r.until("a playlist", || {
            let l = fs::read_to_string(media.join("live.m3u8")).unwrap_or_default();
            l.matches("#EXTINF").count() >= 4
        });

        let page = VideoPage {
            url: serve(media) + "/show.m3u8",
            ..Default::default()
        };
        let from = r.mark();
        r.send(Command::ProbeVideo {
            req: RequestId(1),
            page: page.clone(),
        });
        let i = r.wait_for(from, Duration::from_secs(100), |e| match e {
            Event::VideoProbed { result, .. } => Some(result.clone()),
            _ => None,
        });
        let i = i.unwrap().unwrap();
        println!("{i:?}");
        assert!(i.live);
        let record = |name: &str| {
            let from = r.mark();
            r.send(Command::AddVideo {
                req: RequestId(2),
                item: AddVideo {
                    page: page.clone(),
                    choice: i.choices[0].clone(),
                    dir: r.out(),
                    file_name: name.into(),
                    category: Category::Video,
                    description: String::new(),
                    start: StartMode::Now,
                    on_existing: OnExisting::AutoRename,
                },
            });
            r.wait(from, |e| match e {
                Event::AddDone { result, .. } => Some(result.clone().unwrap()),
                _ => None,
            })
        };

        // Ended by the user.
        let id = record("stopped.mp4");
        std::thread::sleep(Duration::from_secs(10));
        let from = r.mark();
        r.send(Command::Stop(vec![id]));
        r.complete(from, id);
        let secs = length(&r.out().join("stopped.mp4"));
        assert!((8.0..18.0).contains(&secs), "{secs}");

        // EyeDM ends in the middle, and later finishes what it has.
        let id = record("closed.mp4");
        std::thread::sleep(Duration::from_secs(6));
        r.close();
        let from = r.events.borrow().len();
        r.open();
        r.complete(from, id);
        let secs = length(&r.out().join("closed.mp4"));
        assert!((4.0..14.0).contains(&secs), "{secs}");
        assert_eq!(r.listing(), ["closed.mp4", "stopped.mp4"]);
        drop(show);
    }
}
