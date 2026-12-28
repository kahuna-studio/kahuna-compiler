//! Sends what passes the devices over the channel, many times per second.

use std::io::Write;
use std::thread;
use std::time::Duration;

use kahuna_runtime::{IoActivity, IoMeter};

use crate::channel::{self, Reply};

/// Short enough for a level meter to move smoothly.
const INTERVAL: Duration = Duration::from_millis(50);

/// Reports the activity in the background until `output` is closed.
pub(crate) fn report(meter: IoMeter, mut output: impl Write + Send + 'static) {
    thread::spawn(move || {
        let mut previous = IoActivity::default();
        loop {
            thread::sleep(INTERVAL);
            let activity = meter.take();
            if is_news(previous, activity) && channel::send(&mut output, &Reply::from(activity)).is_err() {
                break;
            }
            previous = activity;
        }
    });
}

/// Silence is reported once, when it begins.
fn is_news(previous: IoActivity, activity: IoActivity) -> bool {
    activity != IoActivity::default() || previous != IoActivity::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_is_news_only_when_it_begins() {
        let silence = IoActivity::default();
        let sound = IoActivity { audio_out: 0.5, ..silence };

        assert!(is_news(silence, sound));
        assert!(is_news(sound, sound));
        assert!(is_news(sound, silence));
        assert!(!is_news(silence, silence));
    }
}
