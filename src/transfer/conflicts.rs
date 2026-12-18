//! Only the displayed conflict owns open files. Other collisions keep
//! identities and paths, so a large selection does not exhaust handles.
use super::*;
use std::{collections::VecDeque, sync::mpsc, time::Duration};

pub(crate) enum Reply {
    Ready(Decision),
    Pending(mpsc::Receiver<Decision>),
}

pub(crate) trait Resolver {
    fn ask(&mut self, conflict: &Conflict) -> io::Result<Reply>;
    fn idle(&self) {}
}

impl<F: FnMut(&Conflict) -> io::Result<Decision>> Resolver for F {
    fn ask(&mut self, conflict: &Conflict) -> io::Result<Reply> {
        self(conflict).map(Reply::Ready)
    }
}

pub(super) struct Item<'r> {
    pub source: PathBuf,
    pub parent: PathBuf,
    pub root: Option<&'r Root>,
}

struct Deferred<'r> {
    item: Item<'r>,
    source: Selected,
    target: Selected,
    parents: [FileId; 2],
}

pub(super) struct Consent {
    pub source: File,
    pub existing: Existing,
    pub decision: Decision,
}

struct Prompt {
    response: mpsc::Receiver<Decision>,
    source: File,
    existing: Existing,
}

#[derive(Default)]
pub(super) struct Conflicts<'r> {
    queue: VecDeque<Deferred<'r>>,
    prompt: Option<Prompt>,
}

pub(super) struct Work<'r> {
    pub item: Item<'r>,
    pub consent: Option<Consent>,
    pub guards: Vec<File>,
    pub expected: Option<(Selected, Selected)>,
}

impl<'r> From<Item<'r>> for Work<'r> {
    fn from(item: Item<'r>) -> Self {
        Self {
            item,
            consent: None,
            guards: Vec::new(),
            expected: None,
        }
    }
}

impl<'r> Conflicts<'r> {
    pub fn busy(&self) -> bool {
        self.prompt.is_some()
    }

    // Finish walking one subtree before resuming a deferred directory.
    // Otherwise merging many siblings at once retains a frame per sibling.
    pub fn directory_next(&self) -> bool {
        self.queue.front().is_some_and(|d| d.source.directory)
    }

    pub fn defer(
        &mut self,
        item: Item<'r>,
        source: Selected,
        existing: Existing,
        prompt: Option<(File, mpsc::Receiver<Decision>)>,
    ) -> io::Result<()> {
        let target = Selected::new(existing.id, &existing.meta);
        let parents = [
            onedrive::parent_id(item.source.parent().unwrap())?,
            win32::file_id(&item.parent)?,
        ];
        let entry = Deferred {
            item,
            source,
            target,
            parents,
        };
        if let Some((source, response)) = prompt {
            debug_assert!(!self.busy());
            self.prompt = Some(Prompt {
                response,
                source,
                existing,
            });
            self.queue.push_front(entry);
        } else {
            self.queue.push_back(entry);
        }
        Ok(())
    }

    // Poll between items. Only sleep after the last independent item.
    pub fn next(
        &mut self,
        idle: bool,
        resolver: &impl Resolver,
        state: &Progress,
    ) -> io::Result<Option<Work<'r>>> {
        let consent = if let Some(prompt) = &self.prompt {
            let decision = match prompt.response.try_recv() {
                Ok(d) => d,
                Err(mpsc::TryRecvError::Empty) if !idle => return Ok(None),
                Err(mpsc::TryRecvError::Empty) => loop {
                    state.check()?;
                    resolver.idle();
                    match prompt.response.recv_timeout(Duration::from_millis(100)) {
                        Ok(d) => break d,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => return Err(ErrorKind::Interrupted.into()),
                    }
                },
                Err(_) => return Err(ErrorKind::Interrupted.into()),
            };
            let prompt = self.prompt.take().unwrap();
            Some(Consent {
                source: prompt.source,
                existing: prompt.existing,
                decision,
            })
        } else {
            None
        };
        let Some(entry) = self.queue.pop_front() else {
            return Ok(None);
        };
        state.check()?;
        let item = entry.item;
        let parents = [item.source.parent().unwrap(), &item.parent];
        let guards = pin_parents(parents)?;
        for (index, (parent, id)) in parents.into_iter().zip(entry.parents).enumerate() {
            let actual = if index == 0 {
                onedrive::parent_id(parent)?
            } else {
                win32::file_id(parent)?
            };
            if actual != id {
                return Err(issue(
                    ErrorKind::InvalidData,
                    parent,
                    "확인 중 상위 폴더가 변경되었습니다.",
                ));
            }
        }
        Ok(Some(Work {
            item,
            consent,
            guards,
            expected: Some((entry.source, entry.target)),
        }))
    }
}
