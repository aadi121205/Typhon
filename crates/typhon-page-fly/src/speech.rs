//! Speaks through speech-dispatcher's `spd-say`, one sentence at a time, on its own thread.
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};

pub struct Speech { tx: Option<Sender<(bool, String)>> }

fn find(program: &str) -> Option<PathBuf> { std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(program)).find(|p| p.is_file()) }

/// Of the waiting sentences only urgent ones and the newest are worth saying: old news confuses.
pub fn worth_saying(q: Vec<(bool, String)>) -> Vec<String> {
    let n = q.len(); let mut out: Vec<String> = vec![];
    for (i, (urgent, t)) in q.into_iter().enumerate() { if (urgent || i + 2 >= n) && !out.contains(&t) { out.push(t); } }
    out
}
fn work(exe: PathBuf, rx: Receiver<(bool, String)>) {
    while let Ok(first) = rx.recv() {
        let mut q = vec![first]; q.extend(rx.try_iter());
        for t in worth_saying(q) { let _ = Command::new(&exe).args(["-w", "-N", "typhon", "--", &t]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status(); }
    }
}
impl Speech {
    pub fn new() -> Self {
        let tx = find("spd-say").and_then(|exe| { let (tx, rx) = channel(); std::thread::Builder::new().name("speech".into()).spawn(move || work(exe, rx)).ok().map(|_| tx) });
        Self { tx }
    }
    pub fn available(&self) -> bool { self.tx.is_some() }
    pub fn say(&self, urgent: bool, text: &str) {
        // Letters and digits only: nothing here can be an option or markup.
        let t: String = text.chars().map(|c| if c.is_alphanumeric() || " .,%:-".contains(c) { c } else { ' ' }).take(160).collect();
        if let Some(tx) = &self.tx { let _ = tx.send((urgent, t)); }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn a_backlog_is_cut_to_what_matters() {
        let q = vec![(false, "waypoint 1".into()), (true, "failsafe".into()), (false, "waypoint 2".into()), (true, "failsafe".into()), (false, "waypoint 3".into())];
        assert_eq!(super::worth_saying(q), ["failsafe", "waypoint 3"]);
    }
}
