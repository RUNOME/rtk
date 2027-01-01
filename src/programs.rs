//! Runs helper programs that must not hold up anybody.

use std::{
    io::{self, Read, Write},
    process::{Child, Command, Output, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    thread,
    time::{Duration, Instant},
};

/// Does work that can wait forever on another thread.
fn apart<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<Receiver<io::Result<T>>> {
    let (sender, result) = channel();
    thread::Builder::new()
        .name("helper program".to_owned())
        // Nobody listens any more when the program took too long.
        .spawn(move || drop(sender.send(work())))?;
    Ok(result)
}

/// Reads a pipe to its end.
fn read_all(pipe: Option<impl Read + Send + 'static>) -> io::Result<Receiver<io::Result<Vec<u8>>>> {
    apart(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            pipe.read_to_end(&mut bytes)?;
        }
        Ok(bytes)
    })
}

/// Waits for work on another thread, but not longer than until the end.
fn wait_for<T>(work: &Receiver<io::Result<T>>, end: Instant) -> io::Result<T> {
    let result = work.recv_timeout(end.saturating_duration_since(Instant::now()));
    result.map_err(|error| match error {
        RecvTimeoutError::Timeout => too_late(),
        RecvTimeoutError::Disconnected => io::Error::other("the output of the program is lost"),
    })?
}

fn too_late() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the program took too long")
}

fn collect(child: &mut Child, input: Vec<u8>, limit: Duration) -> io::Result<Output> {
    let end = Instant::now() + limit;
    let (output, problems) = (read_all(child.stdout.take())?, read_all(child.stderr.take())?);
    let pipe = child.stdin.take();
    let written = apart(move || pipe.map_or(Ok(()), |mut pipe| pipe.write_all(&input)))?;
    let (stdout, stderr) = (wait_for(&output, end)?, wait_for(&problems, end)?);
    let status = loop {
        const CHECK_INTERVAL: Duration = Duration::from_millis(5);
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= end {
            return Err(too_late());
        }
        thread::sleep(CHECK_INTERVAL);
    };
    match wait_for(&written, end) {
        // A program that fails early tells its reason instead of reading on.
        Err(error) if status.success() => Err(error),
        _ => Ok(Output { status, stdout, stderr }),
    }
}

/// Gives a program its input and returns what it says, or stops it when it takes longer than the limit.
pub fn output_within(command: &mut Command, input: impl Into<Vec<u8>>, limit: Duration) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let collected = collect(&mut child, input.into(), limit);
    if collected.is_err() {
        // It may have ended just now, which is as good.
        drop(child.kill());
        child.wait()?;
    }
    collected
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATIENCE: Duration = Duration::from_secs(10);

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn programs_get_their_input_and_can_say_a_lot() {
        let output = output_within(&mut shell("cat; echo no >&2; exit 3"), "hello", PATIENCE).expect("it ends");
        assert_eq!(
            (output.stdout.as_slice(), output.stderr.as_slice()),
            (b"hello".as_slice(), b"no\n".as_slice())
        );
        assert_eq!(output.status.code(), Some(3));
        let long = output_within(&mut shell("head -c 300000 /dev/zero"), "", PATIENCE).expect("it ends");
        assert_eq!(long.stdout.len(), 300_000);
    }

    #[test]
    fn a_program_that_hangs_is_stopped() {
        let start = Instant::now();
        let limit = Duration::from_millis(100);
        for script in ["exec sleep 60", "exec >&- 2>&-; exec sleep 60"] {
            let error = output_within(&mut shell(script), "", limit).expect_err("it hangs");
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        }
        assert!(start.elapsed() < PATIENCE);
    }

    #[test]
    fn a_program_that_does_not_read_can_still_fail_with_its_reason() {
        let input = vec![0; 1_000_000];
        let output = output_within(&mut shell("exec <&-; echo why >&2; exit 1"), input, PATIENCE);
        assert_eq!(output.expect("it ends").stderr, b"why\n");
    }
}
