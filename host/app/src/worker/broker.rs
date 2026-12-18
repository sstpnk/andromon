use super::{Request, WorkerCommand, read_line};
use std::{
    io::{self, BufReader, Write},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

static WORKER: OnceLock<Mutex<Weak<Mutex<Broker>>>> = OnceLock::new();
pub(super) fn shared() -> io::Result<Arc<Mutex<Broker>>> {
    let mut current = WORKER
        .get_or_init(|| Mutex::new(Weak::new()))
        .lock()
        .map_err(|error| io::Error::other(error.to_string()))?;
    if let Some(worker) = current.upgrade() {
        return Ok(worker);
    }
    let mut broker = Broker::spawn()?;
    apply_logging(&mut broker).map_err(io::Error::other)?;
    let worker = Arc::new(Mutex::new(broker));
    *current = Arc::downgrade(&worker);
    Ok(worker)
}

fn apply_logging(broker: &mut Broker) -> Result<(), String> {
    let Some(path) = andromon_log::path() else {
        return Ok(());
    };
    let enabled = andromon_log::enabled();
    let actual: bool = broker.exchange(
        "",
        WorkerCommand::Logging { path, enabled },
        Duration::from_secs(3),
    )?;
    if actual != enabled {
        return Err("worker diagnostic state did not change".into());
    }
    Ok(())
}
pub(super) fn sync_logging() -> Result<(), String> {
    let Some(worker) = WORKER.get() else {
        return Ok(());
    };
    let worker = worker.lock().map_err(|error| error.to_string())?.upgrade();
    if let Some(worker) = worker {
        let mut broker = worker.lock().map_err(|error| error.to_string())?;
        apply_logging(&mut broker)?;
    }
    Ok(())
}

pub(super) struct Broker {
    pub(super) child: Child,
    input: Option<SyncSender<Vec<u8>>>,
    replies: Receiver<io::Result<String>>,
}

impl Broker {
    pub fn spawn() -> io::Result<Self> {
        #[cfg(not(test))]
        let executable = std::env::current_exe()?;
        #[cfg(test)]
        let executable = std::env::var_os("ANDROMON_WORKER_EXE")
            .map(std::path::PathBuf::from)
            .ok_or_else(|| {
                io::Error::other(
                    "ANDROMON_WORKER_EXE must point to a built host for hardware tests",
                )
            })?;
        let mut child = Command::new(executable)
            .arg("--session-worker")
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("worker stdin was not created"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("worker stdout was not created"))?;
        let (sender, replies) = mpsc::channel();
        let errors = sender.clone();
        let (commands, writes) = mpsc::sync_channel::<Vec<u8>>(1);
        thread::spawn(move || {
            for message in writes {
                if let Err(error) = input.write_all(&message).and_then(|()| input.flush()) {
                    let _ = errors.send(Err(error));
                    break;
                }
            }
        });
        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let result = read_line(&mut reader);
                let failed = result.is_err();
                if sender.send(result).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input: Some(commands),
            replies,
        })
    }

    fn reply(&self, timeout: Duration) -> io::Result<String> {
        self.replies
            .recv_timeout(timeout)
            .map_err(io::Error::other)?
    }

    pub(super) fn exchange<T: serde::de::DeserializeOwned>(
        &mut self,
        target: &str,
        command: WorkerCommand,
        timeout: Duration,
    ) -> Result<T, String> {
        let transport = (|| {
            let input = self.input.as_ref().ok_or("session worker is closed")?;
            let mut message = serde_json::to_vec(&Request {
                target: target.to_owned(),
                command,
            })
            .map_err(|error| error.to_string())?;
            message.push(b'\n');
            input.try_send(message).map_err(|error| error.to_string())?;
            let response = self.reply(timeout).map_err(|error| error.to_string())?;
            serde_json::from_str::<Result<T, String>>(&response).map_err(|error| error.to_string())
        })();
        match transport {
            Ok(result) => result,
            Err(error) => {
                self.input.take();
                Err(error)
            }
        }
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        // EOF asks the worker to release keys and its display, including after a host crash.
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                _ => {
                    andromon_log::event!(
                        "andromon: session worker did not exit after cleanup request"
                    );
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
    }
}
