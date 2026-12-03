// What's playing, for the pet: the system media session (title, artist, app, genre tags) and the live
// output level, with a simple beat detector so the pet can move in time with the music.
// Windows: the media transport controls + the default output's peak meter. Elsewhere: nothing playing.
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Genre {
    #[default]
    None,
    Electronic,
    Rock,
    HipHop,
    Chill,
    Classical,
    Sad,
    Pop,
}

#[derive(Clone, Default)]
#[allow(dead_code)] // title/artist are kept for display and debugging
pub struct Now {
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub genre: Genre,
    /// smoothed output level 0..1
    pub level: f32,
    pub last_beat: Option<Instant>,
    /// seconds between recent beats (tempo estimate)
    pub beat_gap: f32,
}

impl Now {
    pub fn beat_age(&self) -> f32 {
        self.last_beat.map(|t| t.elapsed().as_secs_f32()).unwrap_or(99.0)
    }
}

pub type Shared = Arc<Mutex<Now>>;

/// Guesses a genre from the session's genre tags, the title, the artist and the app.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn classify(tags: &[String], title: &str, artist: &str) -> Genre {
    let hay = format!("{} | {} | {}", tags.join(" "), title, artist).to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| hay.contains(w));
    if any(&["sad", "slowed", "heartbreak", "lonely", "broken heart", "tears", "miss you", "crying"]) {
        return Genre::Sad;
    }
    if any(&["lofi", "lo-fi", "lo fi", "chill", "ambient", "jazz", "acoustic", "study music", "sleep music", "relax", "bossa", "chillhop", "coffee shop", "rain sounds", "meditation"]) {
        return Genre::Chill;
    }
    if any(&["classical", "orchestra", "symphony", "sonata", "concerto", "mozart", "beethoven", "bach", "chopin", "vivaldi", "debussy", "tchaikovsky", "hans zimmer", "einaudi", "soundtrack", " ost", "piano"]) {
        return Genre::Classical;
    }
    if any(&["metal", "rock", "punk", "grunge", "linkin park", "metallica", "nirvana", "ac/dc", "acdc", "queen", "foo fighters", "slipknot", "green day", "imagine dragons", "guns n", "iron maiden", "arctic monkeys", "system of a down", "bring me the horizon", "white stripes", "evanescence", "my chemical romance"]) {
        return Genre::Rock;
    }
    if any(&["hip hop", "hip-hop", "hiphop", "rap", "trap", "drill", "drake", "eminem", "kendrick", "travis scott", "50 cent", "snoop", "tupac", "2pac", "kanye", "j. cole", "post malone", "juice wrld", "xxxtentacion", "migos", "cardi b", "nicki minaj", "lil "]) {
        return Genre::HipHop;
    }
    if any(&["edm", "house", "techno", "trance", "dubstep", "drum and bass", "dnb", "phonk", "electro", "rave", "bass boosted", "hardstyle", "synthwave", "remix", "club mix", "skrillex", "avicii", "marshmello", "alan walker", "martin garrix", "deadmau5", "daft punk", "calvin harris", "tiesto", "tiësto", "zedd", "porter robinson", "david guetta"]) {
        return Genre::Electronic;
    }
    Genre::Pop
}

#[cfg(windows)]
pub fn spawn() -> Shared {
    let shared: Shared = Arc::new(Mutex::new(Now::default()));
    let out = shared.clone();
    std::thread::Builder::new().name("mc-media".into()).spawn(move || win::run(out)).ok();
    shared
}

#[cfg(not(windows))]
pub fn spawn() -> Shared {
    Arc::new(Mutex::new(Now::default()))
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::time::Duration;
    use windows::Media::Control::{GlobalSystemMediaTransportControlsSessionManager as Manager, GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status};
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

    struct Session {
        playing: bool,
        title: String,
        artist: String,
        tags: Vec<String>,
    }

    fn session() -> Option<Session> {
        let mgr = Manager::RequestAsync().ok()?.get().ok()?;
        let s = mgr.GetCurrentSession().ok()?;
        let playing = s.GetPlaybackInfo().ok()?.PlaybackStatus().ok()? == Status::Playing;
        let props = s.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
        let title = props.Title().map(|t| t.to_string()).unwrap_or_default();
        let artist = props.Artist().map(|t| t.to_string()).unwrap_or_default();
        let tags = props.Genres().ok().map(|g| g.into_iter().map(|h| h.to_string()).collect()).unwrap_or_default();
        Some(Session { playing, title, artist, tags })
    }

    fn meter() -> Option<IAudioMeterInformation> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok()
        }
    }

    pub fn run(out: Shared) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut last_session = Instant::now() - Duration::from_secs(10);
        let mut m: Option<IAudioMeterInformation> = None;
        let (mut level, mut avg) = (0.0f32, 0.0f32);
        let mut last_beat: Option<Instant> = None;
        let mut gaps: Vec<f32> = Vec::new();
        let mut playing = false;
        loop {
            if last_session.elapsed() > Duration::from_millis(2000) {
                last_session = Instant::now();
                let s = session();
                playing = s.as_ref().is_some_and(|s| s.playing);
                let mut o = out.lock().unwrap();
                match s {
                    Some(s) => {
                        o.genre = if s.playing { classify(&s.tags, &s.title, &s.artist) } else { Genre::None };
                        o.title = s.title;
                        o.artist = s.artist;
                    }
                    None => o.genre = Genre::None,
                }
                o.playing = playing;
                drop(o);
                // pick up a changed default output device
                m = if playing { meter() } else { None };
            }
            if !playing {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            // ~30 samples a second while music plays
            let peak = m.as_ref().and_then(|m| unsafe { m.GetPeakValue().ok() }).unwrap_or(0.0);
            level = if peak > level { peak } else { level * 0.86 + peak * 0.14 };
            avg = avg * 0.95 + peak * 0.05;
            let now = Instant::now();
            let since = last_beat.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(9.0);
            if peak > 0.06 && peak > avg * 1.3 && since > 0.24 {
                if since < 2.0 {
                    gaps.push(since);
                    if gaps.len() > 8 {
                        gaps.remove(0);
                    }
                }
                last_beat = Some(now);
            }
            {
                let mut o = out.lock().unwrap();
                o.level = level.min(1.0);
                o.last_beat = last_beat;
                o.beat_gap = if gaps.is_empty() { 0.5 } else { gaps.iter().sum::<f32>() / gaps.len() as f32 };
            }
            std::thread::sleep(Duration::from_millis(33));
        }
    }
}
