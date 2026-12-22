//! macOS: the remote command center takes the media keys, headset buttons
//! and the Control Center's buttons; the now-playing info center names what
//! plays there.

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use objc2_media_player::{
    MPMediaItemPropertyArtist, MPMediaItemPropertyPlaybackDuration, MPMediaItemPropertyTitle,
    MPNowPlayingInfoCenter, MPNowPlayingInfoPropertyElapsedPlaybackTime,
    MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState, MPRemoteCommand,
    MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
};

use super::{Button, NowPlaying};

pub struct Session {
    /// Each command with the target its handler was added as.
    commands: Vec<(Retained<MPRemoteCommand>, Button, Retained<AnyObject>)>,
}

impl Session {
    pub fn new(buttons: async_channel::Sender<Button>) -> Result<Self, String> {
        // SAFETY: called on the main thread, which owns the command center.
        let center = unsafe { MPRemoteCommandCenter::sharedCommandCenter() };
        let commands: Vec<(Retained<MPRemoteCommand>, Button)> = unsafe {
            vec![
                (center.playCommand(), Button::Play),
                (center.pauseCommand(), Button::Pause),
                (center.togglePlayPauseCommand(), Button::Toggle),
                (center.nextTrackCommand(), Button::Next),
                (center.previousTrackCommand(), Button::Previous),
                (center.stopCommand(), Button::Stop),
                (
                    Retained::into_super(center.skipForwardCommand()),
                    Button::Forward,
                ),
                (
                    Retained::into_super(center.skipBackwardCommand()),
                    Button::Back,
                ),
            ]
        };
        let commands = commands
            .into_iter()
            .map(|(command, button)| {
                let send = buttons.clone();
                let handler = RcBlock::new(move |_: NonNull<MPRemoteCommandEvent>| {
                    let _ = send.try_send(button);
                    MPRemoteCommandHandlerStatus::Success
                });
                // SAFETY: the block lives as long as the command keeps it.
                let target = unsafe { command.addTargetWithHandler(&handler) };
                unsafe { command.setEnabled(false) };
                (command, button, target)
            })
            .collect();
        Ok(Self { commands })
    }

    pub fn show(&self, now: Option<&NowPlaying>) -> Result<(), String> {
        // SAFETY: called on the main thread, like every AppKit call here.
        let info = unsafe { MPNowPlayingInfoCenter::defaultCenter() };
        let Some(now) = now else {
            for (command, _, _) in &self.commands {
                unsafe { command.setEnabled(false) };
            }
            unsafe {
                info.setNowPlayingInfo(None);
                info.setPlaybackState(MPNowPlayingPlaybackState::Stopped);
            }
            return Ok(());
        };
        for (command, button, _) in &self.commands {
            let enabled = match button {
                Button::Stop => true,
                Button::Next => now.next && !now.opening,
                Button::Play | Button::Toggle if now.asks => true,
                _ if now.asks => false,
                // Nothing plays yet: only Stop acts.
                _ => !now.opening,
            };
            unsafe { command.setEnabled(enabled) };
        }
        let title = NSString::from_str(&now.title);
        let subtitle = NSString::from_str(&now.subtitle);
        let rate = NSNumber::new_f64(if now.paused || now.opening || now.waiting {
            0.
        } else {
            1.
        });
        let position = now.position.map(NSNumber::new_f64);
        let duration = now.duration.map(NSNumber::new_f64);
        let mut keys: Vec<&NSString> = unsafe {
            vec![
                MPMediaItemPropertyTitle,
                MPMediaItemPropertyArtist,
                MPNowPlayingInfoPropertyPlaybackRate,
            ]
        };
        let mut values: Vec<&AnyObject> = vec![&title, &subtitle, &rate];
        if let Some(position) = &position {
            keys.push(unsafe { MPNowPlayingInfoPropertyElapsedPlaybackTime });
            values.push(position);
        }
        if let Some(duration) = &duration {
            keys.push(unsafe { MPMediaItemPropertyPlaybackDuration });
            values.push(duration);
        }
        let dictionary = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &values);
        unsafe {
            info.setNowPlayingInfo(Some(&dictionary));
            info.setPlaybackState(if now.opening {
                MPNowPlayingPlaybackState::Interrupted
            } else if now.paused {
                MPNowPlayingPlaybackState::Paused
            } else {
                MPNowPlayingPlaybackState::Playing
            });
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for (command, _, target) in &self.commands {
            unsafe { command.removeTarget(Some(target)) };
        }
    }
}
