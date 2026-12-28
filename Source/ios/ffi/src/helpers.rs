//! A helper asked one question by the window (is Tor reached, how fast is a
//! relay): the same entry the wallet uses, on a thread with a stop of its own.
#![forbid(unsafe_code)]

use fly_paycore_pipe_link::HelperStop;
use grinsight_core_ffi::{BuiltIn, Running};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub(crate) struct Threads;

/// Dropping it cancels the network of this one question.
struct Question { code: Arc<OnceLock<u8>>, stop: HelperStop }

/// A worker still unwinding after its question was cancelled writes no answer.
struct Answer(Box<dyn Write + Send>);

impl Write for Answer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if HelperStop::stopped() { return Err(io::ErrorKind::BrokenPipe.into()); }
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        if HelperStop::stopped() { return Err(io::ErrorKind::BrokenPipe.into()); }
        self.0.flush()
    }
}

/// Says the end of a helper even when it panicked: 1, a helper that failed.
struct Said { code: Arc<OnceLock<u8>>, exit: u8 }

impl Drop for Said {
    fn drop(&mut self) { let _ = self.code.set(self.exit); }
}

impl BuiltIn for Threads {
    fn knows(&self, program: &Path) -> bool { fly_paycore_pipe_link::embedded(program).is_some() }

    fn start(&self, program: &Path, args: Vec<String>, input: Box<dyn Read + Send>, output: Box<dyn Write + Send>) -> io::Result<Box<dyn Running>> {
        let entry = fly_paycore_pipe_link::embedded(program).ok_or(io::ErrorKind::NotFound)?;
        let (code, stop) = (Arc::new(OnceLock::new()), HelperStop::default());
        let (told, worker) = (code.clone(), stop.clone());
        std::thread::Builder::new().name("grinsight-question".into()).spawn(move || {
            let mut said = Said { code: told, exit: 1 };
            said.exit = worker.run(|| if worker.cancelled() { 1 } else { entry(args, input, Box::new(Answer(output))) });
        })?;
        Ok(Box::new(Question { code, stop }))
    }
}

impl Running for Question {
    fn ended(&mut self) -> Option<u8> { self.code.get().copied() }
}

impl Drop for Question {
    fn drop(&mut self) {
        self.stop.cancel();
        // The folder of Tor is asked for again by the next question: a short
        // while to let go of it, never an unbounded wait.
        for _ in 0..25 {
            if self.code.get().is_some() { return; }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_answered_by_the_built_in_helper_and_can_be_dropped() -> Result<(), Box<dyn std::error::Error>> {
        super::super::prepare();
        assert!(Threads.knows(Path::new("/x/grinsight-chain")) && !Threads.knows(Path::new("/x/grinsight-exchange")));
        // arguments no helper takes: the code of a wrong call, over no network
        for name in ["grinsight-chain", "grinsight-mailbox"] {
            let mut asked = Threads.start(Path::new(name), vec!["no-such-question".into()], Box::new(io::empty()), Box::new(io::sink()))?;
            let mut code = None;
            for _ in 0..500 {
                code = asked.ended();
                if code.is_some() { break; }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(code, Some(2), "{name}");
        }
        assert!(Threads.start(Path::new("grinsight-exchange"), Vec::new(), Box::new(io::empty()), Box::new(io::sink())).is_err());
        let stop = HelperStop::default();
        drop(Question { code: Arc::new(OnceLock::from(0)), stop: stop.clone() });
        assert!(stop.cancelled());
        Ok(())
    }
}
