//! Hold a synthetic plugin-auth writer across real host starts and reloads.
use std::{
    fs::{self, File},
    io::{self, Write},
    path::PathBuf,
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

pub(super) struct ActiveWriter {
    path: PathBuf,
    owner: &'static [u8],
    stop: Sender<()>,
    beat: Option<JoinHandle<io::Result<()>>>,
}

impl ActiveWriter {
    pub(super) fn hold(path: PathBuf, owner: &'static [u8]) -> Self {
        let mut file = File::create_new(&path).unwrap();
        file.write_all(owner).unwrap();
        let (stop, end) = mpsc::channel();
        // Tokio time may be paused. Touch only the original file, never a
        // replacement at the same path. A missing marker must fail the test.
        let beat = thread::spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = end.recv_timeout(Duration::from_secs(2)) {
                file.set_modified(SystemTime::now())?;
            }
            Ok(())
        });
        Self {
            path,
            owner,
            stop,
            beat: Some(beat),
        }
    }

    pub(super) fn release(mut self) {
        let _ = self.stop.send(());
        self.beat.take().unwrap().join().unwrap().unwrap();
        assert_eq!(fs::read(&self.path).unwrap(), self.owner);
        fs::remove_file(&self.path).unwrap();
    }
}

impl Drop for ActiveWriter {
    fn drop(&mut self) {
        // An assertion before release must also stop the thread before the
        // sandbox is removed. Leave the original panic intact.
        if let Some(beat) = self.beat.take() {
            let _ = self.stop.send(());
            let _ = beat.join();
        }
    }
}
