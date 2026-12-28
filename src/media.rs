//! What Windows says is playing (the session its own volume flyout shows). Events, not polling, on a thread of its own.

use std::sync::{Arc, Mutex, mpsc::{Receiver, Sender, channel}};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Result;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub source: String,
    pub timeline: Option<Timeline>,
    pub playing: bool,
    pub can_previous: bool,
    pub can_toggle: bool,
    pub can_next: bool,
    /// The cover's file as the player gave it (PNG, JPEG...).
    pub art: Arc<[u8]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Timeline {
    start: i64,
    end: i64,
    position: i64,
    updated: i64,
    rate: f64,
    observed: SystemTime,
    seek: Option<(i64, i64)>,
}

impl Timeline {
    pub fn seek_position(&self, fraction: f32) -> Option<i64> {
        let (min, max) = self.seek?;
        let position = self.start + ((self.end - self.start) as f64 * f64::from(fraction.clamp(0.0, 1.0))) as i64;
        Some(position.clamp(min, max))
    }

    pub fn seconds(&self, playing: bool) -> (f64, f64) {
        let duration = (self.end - self.start) as f64 / 10_000_000.0;
        let elapsed = if !playing {
            0.0
        } else if self.updated > 0 {
            let windows_seconds = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64() + 11_644_473_600.0;
            (windows_seconds - self.updated as f64 / 10_000_000.0).max(0.0)
        } else {
            self.observed.elapsed().unwrap_or_default().as_secs_f64()
        };
        let position = (self.position - self.start) as f64 / 10_000_000.0 + elapsed * self.rate;
        (position.clamp(0.0, duration), duration)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Previous,
    PlayPause,
    Next,
}

pub enum Msg {
    Read,
    Press(Button),
    Seek { source: String, position: i64 },
    /// Follow this player; `None` leaves the choice to Windows.
    Choose(Option<String>),
    /// The players to leave out.
    Hide(Vec<String>),
}

/// What the user asked for. The chosen player is forgotten when DockPlay ends.
#[derive(Clone, Default)]
pub struct Wish {
    pub chosen: Option<String>,
    pub hidden: Vec<String>,
}

/// The players that are open (their app ids), hidden ones too, for the menu.
pub static PLAYERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Follows the media session. `tell` runs on the media thread, at every change; `None` means nothing has a session.
pub fn follow(wish: Wish, tell: impl Fn(Option<Track>) + Send + 'static) -> Sender<Msg> {
    let (tx, rx) = channel();
    let wake = tx.clone();
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _ = run(&wake, &rx, wish, tell);
    });
    tx
}

fn run(wake: &Sender<Msg>, rx: &Receiver<Msg>, mut wish: Wish, tell: impl Fn(Option<Track>)) -> Result<()> {
    let manager = Manager::RequestAsync()?.join()?;
    let tx = wake.clone();
    manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
        let _ = tx.send(Msg::Read);
        Ok(())
    }))?;
    let tx = wake.clone();
    manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
        let _ = tx.send(Msg::Read);
        Ok(())
    }))?;
    let mut current: Option<(Session, i64, i64, i64)> = None;
    let mut last = None;
    let _ = wake.send(Msg::Read);
    while let Ok(msg) = rx.recv() {
        if command(current.as_ref().map(|c| &c.0), msg, &mut wish) {
            continue;
        }
        // The events come in bursts with half-filled properties: wait for the burst to end.
        while let Ok(more) = rx.recv_timeout(Duration::from_millis(100)) {
            command(current.as_ref().map(|c| &c.0), more, &mut wish);
        }
        let session = followed(&manager, &wish);
        if session.as_ref() != current.as_ref().map(|c| &c.0) {
            if let Some((old, a, b, timeline)) = current.take() {
                let _ = old.RemovePlaybackInfoChanged(a);
                let _ = old.RemoveMediaPropertiesChanged(b);
                let _ = old.RemoveTimelinePropertiesChanged(timeline);
            }
            if let Some(s) = &session {
                let (t1, t2) = (wake.clone(), wake.clone());
                let a = s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = t1.send(Msg::Read);
                    Ok(())
                }));
                let b = s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = t2.send(Msg::Read);
                    Ok(())
                }));
                let tx = wake.clone();
                let timeline = s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = tx.send(Msg::Read);
                    Ok(())
                }));
                current = Some((s.clone(), a.unwrap_or(0), b.unwrap_or(0), timeline.unwrap_or(0)));
            }
        }
        let track = session.and_then(|s| read(&s).ok()).filter(|t| !t.title.is_empty());
        if last.as_ref() != Some(&track) {
            tell(track.clone());
            last = Some(track);
        }
    }
    Ok(())
}

/// The session to show, among the ones the user lets in.
fn followed(manager: &Manager, wish: &Wish) -> Option<Session> {
    let id = |s: &Session| s.SourceAppUserModelId().unwrap_or_default().to_string();
    let sessions: Vec<Session> = manager.GetSessions().map(|all| all.into_iter().collect()).unwrap_or_default();
    let players: Vec<(String, bool)> = sessions.iter().map(|s| {
        (id(s), s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|p| p == Status::Playing))
    }).collect();
    let mut names: Vec<String> = Vec::new();
    for (name, _) in &players {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    *PLAYERS.lock().unwrap_or_else(|p| p.into_inner()) = names;
    let current = manager.GetCurrentSession().ok();
    let current_id = current.as_ref().map(id);
    match pick(&players, current_id.as_deref(), wish) {
        // (Windows' own object: it knows which of an app's sessions it means)
        Some(i) if current_id.as_ref() == Some(&players[i].0) => current,
        Some(i) => Some(sessions[i].clone()),
        None => current.filter(|_| current_id.is_some_and(|c| allowed(&c, wish))),
    }
}

fn allowed(id: &str, wish: &Wish) -> bool {
    !wish.hidden.iter().any(|h| h == id)
}

/// The chosen player while it is there, else Windows' current one, else one that plays, else any.
fn pick(players: &[(String, bool)], current: Option<&str>, wish: &Wish) -> Option<usize> {
    let find = |test: &dyn Fn(&str, bool) -> bool| players.iter().position(|(id, playing)| allowed(id, wish) && test(id, *playing));
    find(&|id, _| wish.chosen.as_deref() == Some(id))
        .or_else(|| find(&|id, _| current == Some(id)))
        .or_else(|| find(&|_, playing| playing))
        .or_else(|| find(&|_, _| true))
}

/// Does what a message asks; false when the session has to be read again.
fn command(session: Option<&Session>, msg: Msg, wish: &mut Wish) -> bool {
    match msg {
        Msg::Read => return false,
        Msg::Choose(player) => {
            wish.chosen = player;
            return false;
        }
        Msg::Hide(players) => {
            wish.hidden = players;
            return false;
        }
        Msg::Press(button) => press(session, button),
        Msg::Seek { source, position } => {
            if let Some(session) = session
                && session.SourceAppUserModelId().is_ok_and(|id| id == source.as_str())
                && session.GetPlaybackInfo().and_then(|info| info.Controls())
                    .and_then(|controls| controls.IsPlaybackPositionEnabled()).unwrap_or(false)
            {
                let _ = session.TryChangePlaybackPositionAsync(position);
            }
        }
    }
    true
}

fn press(session: Option<&Session>, b: Button) {
    let Some(s) = session else { return };
    // (the player may refuse; its events say what happened)
    let _ = match b {
        Button::Previous => s.TrySkipPreviousAsync(),
        Button::PlayPause => {
            let Ok(info) = s.GetPlaybackInfo() else { return };
            let Ok(controls) = info.Controls() else { return };
            if controls.IsPlayPauseToggleEnabled().unwrap_or(false) {
                s.TryTogglePlayPauseAsync()
            } else if info.PlaybackStatus().ok() == Some(Status::Playing) {
                s.TryPauseAsync()
            } else {
                s.TryPlayAsync()
            }
        }
        Button::Next => s.TrySkipNextAsync(),
    };
}

fn read(s: &Session) -> Result<Track> {
    let info = s.GetPlaybackInfo()?;
    let c = info.Controls()?;
    let props = s.TryGetMediaPropertiesAsync()?.join()?;
    Ok(Track {
        title: props.Title()?.to_string(),
        artist: props.Artist()?.to_string(),
        source: s.SourceAppUserModelId().unwrap_or_default().to_string(),
        timeline: read_timeline(s, info.PlaybackRate().and_then(|rate| rate.Value()).unwrap_or(1.0), c.IsPlaybackPositionEnabled().unwrap_or(false)),
        playing: info.PlaybackStatus()? == Status::Playing,
        can_previous: c.IsPreviousEnabled()?,
        can_toggle: c.IsPlayPauseToggleEnabled()? || c.IsPlayEnabled()? || c.IsPauseEnabled()?,
        can_next: c.IsNextEnabled()?,
        art: props.Thumbnail().and_then(|t| bytes(&t)).unwrap_or_default().into(),
    })
}

fn read_timeline(session: &Session, rate: f64, can_seek: bool) -> Option<Timeline> {
    let timeline = session.GetTimelineProperties().ok()?;
    let start = timeline.StartTime().ok()?.Duration;
    let end = timeline.EndTime().ok()?.Duration;
    let length = end.checked_sub(start)?;
    if length <= 0 {
        return None;
    }
    let position = timeline.Position().ok()?.Duration.clamp(start, end);
    let updated = timeline.LastUpdatedTime().ok()?.UniversalTime;
    let seek = if can_seek {
        let min = timeline.MinSeekTime().ok().map_or(start, |value| value.Duration);
        let max = timeline.MaxSeekTime().ok().map_or(end, |value| value.Duration);
        // Some players publish a duration but leave both seek bounds at zero.
        if min == 0 && max == 0 { Some((start, end)) } else { (min < max).then_some((min, max)) }
    } else {
        None
    };
    Some(Timeline {
        start, end, position, updated, seek,
        rate: if rate.is_finite() { rate } else { 1.0 },
        observed: if updated > 0 { UNIX_EPOCH } else { SystemTime::now() },
    })
}

/// A cover's bytes; nothing for one over 8 MB.
fn bytes(r: &IRandomAccessStreamReference) -> Result<Vec<u8>> {
    let stream = r.OpenReadAsync()?.join()?;
    let size = stream.Size()?;
    if size == 0 || size > 8 << 20 {
        return Ok(Vec::new());
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let got = reader.LoadAsync(size as u32)?.join()?;
    let mut buf = vec![0; got as usize];
    reader.ReadBytes(&mut buf)?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_followed_player_is_the_chosen_one_and_never_a_hidden_one() {
        let players = [("Chrome".to_string(), true), ("Spotify.exe".to_string(), false), ("vlc.exe".to_string(), true)];
        let wish = |chosen: Option<&str>, hide| Wish { chosen: chosen.map(String::from), hidden: if hide { vec!["Chrome".into()] } else { Vec::new() } };
        assert_eq!(pick(&players, Some("Chrome"), &wish(None, false)), Some(0));
        assert_eq!(pick(&players, Some("Chrome"), &wish(Some("Spotify.exe"), false)), Some(1));
        assert_eq!(pick(&players, Some("Chrome"), &wish(Some("closed.exe"), false)), Some(0));
        assert_eq!(pick(&players, Some("Chrome"), &wish(None, true)), Some(2));
        assert_eq!(pick(&players, Some("Chrome"), &wish(Some("Chrome"), true)), Some(2));
        assert_eq!(pick(&players[..2], Some("Chrome"), &wish(None, true)), Some(1));
        assert_eq!(pick(&players[..1], Some("Chrome"), &wish(None, true)), None);
    }
}
