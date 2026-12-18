// src/cue/cue_list.rs — список кью

use crate::cue::{Cue, CueState, CueType};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CueList {
    pub name: String,
    pub cues: Vec<Cue>,
}

impl CueList {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            cues: vec![],
        }
    }

    pub fn add(&mut self, mut cue: Cue) {
        if cue.number.trim().is_empty() {
            let next_number = self
                .cues
                .iter()
                .filter_map(|existing| existing.number.trim().parse::<u64>().ok())
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            cue.number = next_number.to_string();
        }
        self.cues.push(cue);
    }

    pub fn remove(&mut self, id: Uuid) {
        // Cue numbers are stable identifiers used by operators and target labels.
        // Removing a cue must not silently renumber the remaining project.
        self.cues.retain(|c| c.id != id);
    }

    pub fn find(&self, id: Uuid) -> Option<&Cue> {
        self.cues.iter().find(|c| c.id == id)
    }

    pub fn find_mut(&mut self, id: Uuid) -> Option<&mut Cue> {
        self.cues.iter_mut().find(|c| c.id == id)
    }

    pub fn active_count(&self) -> usize {
        self.cues.iter().filter(|c| c.is_active()).count()
    }

    pub fn pause_all(&mut self) {
        for c in &mut self.cues {
            if matches!(
                c.state,
                CueState::Waiting | CueState::Playing | CueState::FadingIn | CueState::FadingOut
            ) {
                if c.state == CueState::Waiting {
                    c.paused_from_waiting = true;
                }
                c.state = CueState::Paused;
            }
        }
    }

    pub fn resume_all(&mut self) {
        for c in &mut self.cues {
            if c.state == CueState::Paused {
                if c.paused_from_waiting {
                    c.paused_from_waiting = false;
                    c.state = CueState::Waiting;
                } else {
                    c.state = match &c.cue_type {
                        CueType::Fade { fade_in: true, .. } => CueState::FadingIn,
                        CueType::Fade { fade_in: false, .. } => CueState::FadingOut,
                        _ => CueState::Playing,
                    };
                }
            }
        }
    }

    pub fn stop_all(&mut self) {
        for c in &mut self.cues {
            c.state = CueState::Stopped;
            c.position_secs = 0.0;
            c.loop_repeats_remaining = None;
            c.clear_wait_runtime();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CueList;
    use crate::cue::{Cue, CueState, CueType, FadeCurve};

    #[test]
    fn resume_all_restores_fade_in_and_fade_out_states_instead_of_playing() {
        let mut list = CueList::new("Fade Resume Test");
        let mut audio = Cue::new_typed(CueType::Audio);
        audio.state = CueState::Playing;
        let audio_id = audio.id;

        let mut fade_in = Cue::new_typed(CueType::Fade {
            target_id: Some(audio_id),
            all_active: false,
            fade_in: true,
            duration_secs: 3.0,
            stop_on_finish: false,
            target_volume: Some(1.0),
            fade_curve: FadeCurve::Linear,
            custom_fade_points: vec![[0.0, 0.0], [1.0, 1.0]],
        });
        fade_in.state = CueState::FadingIn;

        let mut fade_out = Cue::new_typed(CueType::Fade {
            target_id: Some(audio_id),
            all_active: false,
            fade_in: false,
            duration_secs: 3.0,
            stop_on_finish: true,
            target_volume: Some(0.0),
            fade_curve: FadeCurve::Linear,
            custom_fade_points: vec![[0.0, 0.0], [1.0, 1.0]],
        });
        fade_out.state = CueState::FadingOut;

        let fade_in_id = fade_in.id;
        let fade_out_id = fade_out.id;
        list.add(audio);
        list.add(fade_in);
        list.add(fade_out);

        list.pause_all();
        assert_eq!(list.find(audio_id).unwrap().state, CueState::Paused);
        assert_eq!(list.find(fade_in_id).unwrap().state, CueState::Paused);
        assert_eq!(list.find(fade_out_id).unwrap().state, CueState::Paused);

        list.resume_all();
        assert_eq!(list.find(audio_id).unwrap().state, CueState::Playing);
        assert_eq!(list.find(fade_in_id).unwrap().state, CueState::FadingIn);
        assert_eq!(list.find(fade_out_id).unwrap().state, CueState::FadingOut);
    }

    #[test]
    fn pause_all_and_resume_all_preserve_waiting_cues() {
        let mut list = CueList::new("Wait Pause Test");
        let mut waiting = Cue::new_typed(CueType::Audio);
        waiting.state = CueState::Waiting;
        let waiting_id = waiting.id;
        list.add(waiting);

        list.pause_all();
        let paused = list.find(waiting_id).unwrap();
        assert_eq!(paused.state, CueState::Paused);
        assert!(paused.paused_from_waiting);

        list.resume_all();
        let resumed = list.find(waiting_id).unwrap();
        assert_eq!(resumed.state, CueState::Waiting);
        assert!(!resumed.paused_from_waiting);
    }
}
