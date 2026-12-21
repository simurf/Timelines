//! Windows: keep one Timelines window. When files are opened with "Open with" while Timelines is
//! already running, or when several files are opened that way at once, Windows starts a new
//! Timelines.exe for each file. Each of those hands its files to the first one over a local
//! socket and quits, so the usual rule still holds: one file opens in the viewer, several go to
//! Batch convert.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

/// A fixed port on the loopback address only; nothing outside this computer can reach it.
const PORT: u16 = 47_391;
const HELLO: &str = "TIMELINES-OPEN-1";

/// Returns true if another Timelines took the files, in which case this one should quit.
/// Otherwise starts listening for files from later launches and returns false.
pub fn hand_over_or_listen(paths: &[PathBuf]) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, PORT));
    match TcpListener::bind(addr) {
        Ok(listener) => {
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut lines = BufReader::new(stream).lines().map_while(Result::ok);
                    if lines.next().as_deref() != Some(HELLO) {
                        continue;
                    }
                    let files: Vec<PathBuf> = lines.filter(|l| !l.is_empty()).map(PathBuf::from).collect();
                    crate::opened::push_gathered(files);
                }
            });
            false
        }
        // The port is taken: most likely by a running Timelines. If it doesn't answer, run
        // as a separate window rather than lose the files.
        Err(_) => {
            if paths.is_empty() {
                return false;
            }
            let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else { return false };
            let mut msg = format!("{HELLO}\n");
            for p in paths {
                // The running Timelines may have another working folder.
                let p = std::path::absolute(p).unwrap_or_else(|_| p.clone());
                msg.push_str(&p.to_string_lossy());
                msg.push('\n');
            }
            stream.write_all(msg.as_bytes()).is_ok() && stream.flush().is_ok()
        }
    }
}
