//! Requests to other servers that can be stopped at any time.

use crate::media::{Cancel, Error, Result, other};
use std::io::ErrorKind;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// Without `total`, a request may take as long as it needs.
pub(crate) fn agent(connect: Duration, total: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(total)
        .timeout_connect(Some(connect))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Does something with an agent and stops waiting for it when the work is cancelled.
pub(crate) fn stoppable<T: Send + 'static>(
    agent: &ureq::Agent,
    cancel: &Cancel,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let (finished, waiting) = mpsc::channel();
    // On its own thread, because Windows only wakes a reader up when the other side reacts.
    std::thread::spawn(move || finished.send(work()));
    loop {
        match waiting.recv_timeout(Duration::from_millis(100)) {
            Err(RecvTimeoutError::Timeout) => {
                if let Err(cancelled) = cancel.check() {
                    // The other side stops as well when nobody is listening any more.
                    agent.clone().shutdown();
                    return Err(cancelled);
                }
            }
            Ok(result) => return cancel.check().and(result),
            Err(RecvTimeoutError::Disconnected) => return other("the request failed"),
        }
    }
}

/// Explains why there was no answer, in a way that helps to repair it.
pub(crate) fn unreachable(address: &str, error: ureq::Error) -> Error {
    use ureq::{Error as E, Timeout};
    let nobody = match &error {
        E::ConnectionFailed | E::Timeout(Timeout::Connect) => true,
        E::Io(e) => matches!(
            e.kind(),
            ErrorKind::ConnectionRefused | ErrorKind::HostUnreachable | ErrorKind::TimedOut
        ),
        _ => false,
    };
    let has_port = |port: &str| {
        let host = address.split('/').nth(2).unwrap_or_default();
        host.ends_with(port)
    };
    Error::Other(match error {
        _ if nobody && has_port(":11434") => {
            format!("Ollama does not answer at {address}. Start it and try again")
        }
        _ if nobody && has_port(":1234") => format!(
            "LM Studio does not answer at {address}. Start its server under Developer and try again"
        ),
        _ if nobody => format!("nothing answers at {address}. Is the server running?"),
        E::HostNotFound => {
            format!("cannot find {address}. Check the address and your internet connection")
        }
        E::BadUri(_) | E::Http(_) => format!("“{address}” is not a web address"),
        E::Timeout(_) => format!("{address} took too long to answer"),
        E::Tls(_) | E::Rustls(_) if address.starts_with("https://") => format!(
            "{address} does not offer a safe connection. In your own network, the address usually starts with http://"
        ),
        e => format!("cannot reach {address}: {e}"),
    })
}

/// Downloads a file and tells how much of it is there.
pub(crate) fn download(url: &str, target: &std::path::Path, job: &crate::job::Job) -> Result<()> {
    use std::io::{Read, Write};
    let partial = target.with_extension("partial");
    let failed = |e: std::io::Error| Error::Io("the download".into(), e);
    let agent = agent(Duration::from_secs(15), None);
    let (own, listener) = (agent.clone(), job.clone());
    let (url, file) = (url.to_string(), partial.clone());
    let result = stoppable(&agent, &job.cancel, move || {
        let mut response = own.get(&url).call().map_err(|e| unreachable(&url, e))?;
        if !response.status().is_success() {
            return other(format!("{url} answered {}", response.status()));
        }
        let size = response.body().content_length().unwrap_or(0);
        let mut file = std::fs::File::create(&file).map_err(failed)?;
        let mut reader = response.body_mut().as_reader();
        let mut buffer = vec![0; 1 << 18];
        let mut done = 0;
        loop {
            let count = reader.read(&mut buffer).map_err(failed)?;
            if count == 0 {
                break;
            }
            file.write_all(&buffer[..count]).map_err(failed)?;
            done += count as u64;
            if size > 0 {
                listener.progress(done as f64 / size as f64);
            }
        }
        Ok(())
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
        return result;
    }
    std::fs::rename(&partial, target).map_err(failed)
}
