//! Where a part of a turn goes: the chat, the call, a voice message.

use crate::state::InCall;

/// A part of a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    /// A message before the last one; `first` of the turn, which the call
    /// has not said yet
    Progress { first: bool },
    /// The last message, which speech says `whole` or in part
    Answer { whole: bool },
    /// "Done.": the turn worked and said nothing
    Done,
}

/// What decides where a part of a turn goes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Facts {
    pub part: Part,
    /// How the turn came: said in a call, or while one was up
    pub call: InCall,
    pub by: By,
    /// The bot is in a call in the chat of the turn
    pub up: bool,
    /// `!transcript on`
    pub transcript: bool,
    /// The turn asks for a voice message
    pub spoken: bool,
}

/// Who started a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum By {
    Owner,
    /// A prompt from the machine
    Machine,
}

/// How the chat shows a part of a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Show {
    Hidden,
    Quiet,
    /// Only what the call does not say whole
    Unsaid,
    Shown,
}

/// When the call says a part of a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Call {
    Never,
    Now,
    /// At a quiet moment
    Later,
}

/// Where a part of a turn goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Route {
    pub chat: Show,
    pub call: Call,
    pub voice: bool,
}

/// Where the part of a turn that `facts` tell of goes.
pub(super) fn route(facts: Facts) -> Route {
    let Facts {
        part,
        call,
        by,
        up,
        transcript,
        spoken,
    } = facts;
    let local = by == By::Machine;
    let unshown = call == InCall::Heard && !transcript;
    let quiet = |chat| Route {
        chat,
        call: Call::Never,
        voice: false,
    };
    match part {
        Part::Progress { first: true } if !local && up && call != InCall::No => Route {
            chat: if unshown { Show::Unsaid } else { Show::Quiet },
            call: Call::Now,
            voice: false,
        },
        Part::Progress { .. } if local || unshown && up => quiet(Show::Hidden),
        Part::Progress { .. } => quiet(Show::Quiet),
        _ if unshown && up => Route {
            chat: Show::Unsaid,
            call: Call::Now,
            voice: false,
        },
        Part::Done if local => quiet(Show::Hidden),
        _ => {
            let call = match () {
                () if !up || call == InCall::No => Call::Never,
                () if local => Call::Later,
                () => Call::Now,
            };
            let whole = !matches!(part, Part::Answer { whole: false });
            let chat = if call == Call::Later && whole {
                Show::Quiet
            } else {
                Show::Shown
            };
            Route {
                chat,
                call,
                voice: spoken && call == Call::Never && matches!(part, Part::Answer { .. }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: InCall = InCall::Heard;
    const A: InCall = InCall::Aloud;
    const N: InCall = InCall::No;
    const O: By = By::Owner;
    const M: By = By::Machine;

    #[test]
    fn each_part_of_a_turn_goes_where_the_table_says() {
        use Call::{Later, Never, Now};
        use Part::Done;
        const PROGRESS: Part = Part::Progress { first: false };
        const FIRST: Part = Part::Progress { first: true };
        const ANSWER: Part = Part::Answer { whole: true };
        const PART: Part = Part::Answer { whole: false };
        use Show::{Hidden, Quiet, Shown, Unsaid};
        // part, call, by, up, transcript, spoken: chat, call, voice
        let table = [
            (PROGRESS, H, O, true, false, false, Hidden, Never, false),
            (PROGRESS, H, O, true, true, false, Quiet, Never, false),
            (PROGRESS, H, O, false, false, false, Quiet, Never, false),
            (PROGRESS, A, O, true, false, false, Quiet, Never, false),
            (PROGRESS, A, M, true, false, false, Hidden, Never, false),
            (PROGRESS, N, O, false, false, true, Quiet, Never, false),
            (FIRST, H, O, true, false, false, Unsaid, Now, false),
            (FIRST, H, O, true, true, true, Quiet, Now, false),
            (FIRST, A, O, true, false, false, Quiet, Now, false),
            (FIRST, H, O, false, false, false, Quiet, Never, false),
            (FIRST, A, M, true, false, false, Hidden, Never, false),
            (FIRST, N, O, true, false, false, Quiet, Never, false),
            (ANSWER, H, O, true, false, true, Unsaid, Now, false),
            (ANSWER, H, O, false, false, true, Shown, Never, true),
            (ANSWER, H, O, true, true, true, Shown, Now, false),
            (ANSWER, H, O, false, true, true, Shown, Never, true),
            (ANSWER, A, O, true, false, true, Shown, Now, false),
            (ANSWER, A, O, false, false, true, Shown, Never, true),
            (ANSWER, A, M, true, false, false, Quiet, Later, false),
            (PART, A, M, true, false, false, Shown, Later, false),
            (PART, H, O, true, false, true, Unsaid, Now, false),
            (ANSWER, A, M, false, false, false, Shown, Never, false),
            (ANSWER, N, O, true, false, true, Shown, Never, true),
            (ANSWER, N, O, false, false, false, Shown, Never, false),
            (Done, H, O, true, false, false, Unsaid, Now, false),
            (Done, H, O, false, false, true, Shown, Never, false),
            (Done, H, O, true, true, false, Shown, Now, false),
            (Done, A, O, true, false, false, Shown, Now, false),
            (Done, A, M, true, false, false, Hidden, Never, false),
            (Done, N, M, false, false, false, Hidden, Never, false),
            (Done, N, O, false, false, true, Shown, Never, false),
        ];
        for row @ (part, call, by, up, transcript, spoken, chat, said, voice) in table {
            let facts = Facts {
                part,
                call,
                by,
                up,
                transcript,
                spoken,
            };
            let want = Route {
                chat,
                call: said,
                voice,
            };
            assert_eq!(route(facts), want, "{row:?}");
        }
    }
}
