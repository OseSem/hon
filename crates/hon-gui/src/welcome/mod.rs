//! The first start: a hello, then a look, how to read, library folders and a source repo,
//! a step at a time. Each choice is saved as it's made, so quitting partway picks up at the
//! same step; the welcome counts as done once "Open hon" is pressed.

pub mod gate;
mod preview;
mod view;

#[allow(unused_imports, reason = "phase B draws the screens that use these")]
pub use preview::preview;
pub use view::view;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Hello,
    Look,
    Reading,
    Library,
    Sources,
    Done,
}

impl Step {
    pub const ALL: [Step; 6] = [
        Step::Hello,
        Step::Look,
        Step::Reading,
        Step::Library,
        Step::Sources,
        Step::Done,
    ];

    pub fn index(self) -> u8 {
        self as u8
    }

    pub fn from_index(i: u8) -> Step {
        Step::ALL
            .get(usize::from(i))
            .copied()
            .unwrap_or(Step::Hello)
    }

    fn next(self) -> Step {
        Step::from_index((self.index() + 1).min(Step::Done.index()))
    }

    fn back(self) -> Step {
        Step::from_index(self.index().saturating_sub(1))
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    Next,
    Back,
}

/// Where the welcome is, and which of its required choices were made.
#[derive(Debug, Clone)]
pub struct Welcome {
    pub step: Step,
    pub looked: bool,
    pub picked_mode: bool,
    pub picked_order: bool,
}

impl Welcome {
    /// At `step`, as saved when hon was last closed. Steps already passed were answered.
    pub fn at(step: Step) -> Welcome {
        Welcome {
            step,
            looked: step > Step::Look,
            picked_mode: step > Step::Reading,
            picked_order: step > Step::Reading,
        }
    }

    /// Why Continue can't be pressed yet, if it can't.
    pub fn waiting_for(&self) -> Option<&'static str> {
        match self.step {
            Step::Look if !self.looked => Some("Pick a look to go on."),
            Step::Reading if !(self.picked_mode && self.picked_order) => {
                Some("Pick both to go on.")
            }
            _ => None,
        }
    }

    /// Moves along; `false` when the step's choices aren't made yet.
    pub fn update(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Next if self.waiting_for().is_some() => return false,
            Msg::Next => self.step = self.step.next(),
            Msg::Back => self.step = self.step.back(),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_steps_hold_until_answered() {
        let mut w = Welcome::at(Step::Hello);
        assert!(w.update(Msg::Next));
        assert_eq!(w.step, Step::Look);
        assert!(!w.update(Msg::Next), "no look picked");
        w.looked = true;
        assert!(w.update(Msg::Next));
        w.picked_mode = true;
        assert!(!w.update(Msg::Next), "the page order isn't picked");
        w.picked_order = true;
        assert!(w.update(Msg::Next));
        assert_eq!(w.step, Step::Library);
    }

    #[test]
    fn optional_steps_and_back_move_freely() {
        let mut w = Welcome::at(Step::Library);
        assert!(w.update(Msg::Next));
        assert!(w.update(Msg::Next));
        assert_eq!(w.step, Step::Done);
        assert!(w.update(Msg::Next));
        assert_eq!(w.step, Step::Done, "nothing past the end");
        w.update(Msg::Back);
        assert_eq!(w.step, Step::Sources);
    }

    #[test]
    fn coming_back_partway_keeps_earlier_answers() {
        let w = Welcome::at(Step::Library);
        assert!(w.looked && w.picked_mode && w.picked_order);
        assert_eq!(Step::from_index(Step::Sources.index()), Step::Sources);
        assert_eq!(Step::from_index(40), Step::Hello);
    }
}
