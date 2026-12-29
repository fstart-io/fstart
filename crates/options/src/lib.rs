//! User configuration overrides (`u32` values by key) with whole-set validation.

#![no_std]

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(feature = "alloc")]
pub mod cfr;
pub mod cmos;
#[cfg(all(test, feature = "alloc"))]
mod tests;
#[cfg(feature = "varstore")]
pub mod varstore;

#[cfg(feature = "alloc")]
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    /// Storage name: stable across builds, ASCII.
    pub key: &'static str,
    pub form: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
}

impl Meta {
    pub const fn bool(
        key: &'static str,
        form: &'static str,
        label: &'static str,
        help: &'static str,
    ) -> Self {
        Self {
            key,
            form,
            label,
            help,
            kind: Kind::Bool,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Enum(&'static [Choice]),
    /// `min..=max` in steps of `step` from `min`.
    Number {
        min: u32,
        max: u32,
        step: u32,
    },
}

impl Kind {
    pub fn contains(&self, value: u32) -> bool {
        match *self {
            Self::Bool => value <= 1,
            Self::Enum(choices) => choices.iter().any(|c| c.value == value),
            Self::Number { min, max, step } => {
                (min..=max).contains(&value) && (value - min).is_multiple_of(step.max(1))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub value: u32,
    pub label: &'static str,
}

impl Choice {
    pub const fn new(value: u32, label: &'static str) -> Self {
        Self { value, label }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Editable,
    /// Shown greyed out with the reason; a stored value is ignored.
    Inactive(&'static str),
}

pub struct Knob<C: 'static> {
    pub meta: Meta,
    pub get: fn(&C) -> u32,
    /// Only called with a value accepted by [`Meta::kind`].
    pub set: fn(&mut C, u32),
    pub available: fn(&C) -> Availability,
}

impl<C> Knob<C> {
    pub const fn new(meta: Meta, get: fn(&C) -> u32, set: fn(&mut C, u32)) -> Self {
        Self {
            meta,
            get,
            set,
            available: |_| Availability::Editable,
        }
    }

    pub const fn when(self, available: fn(&C) -> Availability) -> Self {
        Self { available, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub meta: &'static Meta,
    pub default: u32,
    pub availability: Availability,
}

pub fn describe<C>(knobs: &'static [Knob<C>], config: &C, each: &mut dyn FnMut(Entry)) {
    for knob in knobs {
        each(Entry {
            meta: &knob.meta,
            default: (knob.get)(config),
            availability: (knob.available)(config),
        });
    }
}

/// Knobs with the board's values of their configuration: what a stage
/// resolves the stored overrides over, and what the build lists as the
/// board's options. One value serves both, so they cannot differ.
pub struct OptionSet<C: 'static> {
    pub knobs: &'static [Knob<C>],
    /// The board's configuration, before any override. A board that
    /// detects part of it at boot gives what its fixed hardware offers.
    pub board: C,
}

/// The options of a set, whatever its configuration: a board lists the
/// sets it offers as `&[&dyn Describe]`. The build runs the list on the
/// host for the options a firmware image offers; nothing else describes
/// them.
pub trait Describe: Sync {
    fn describe(&self, each: &mut dyn FnMut(Entry));
}

impl<C: Sync + 'static> Describe for OptionSet<C> {
    fn describe(&self, each: &mut dyn FnMut(Entry)) {
        describe(self.knobs, &self.board, each)
    }
}

/// The first key two of `metas` share, for a board test over every knob
/// set it offers.
pub fn duplicate_key<'a, I>(metas: I) -> Option<&'static str>
where
    I: IntoIterator<Item = &'a Meta> + Clone,
{
    for (i, meta) in metas.clone().into_iter().enumerate() {
        if metas.clone().into_iter().take(i).any(|m| m.key == meta.key) {
            return Some(meta.key);
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceError {
    Unavailable,
    Corrupt,
}

pub trait Source {
    fn name(&self) -> &'static str;
    fn names(&self, each: &mut dyn FnMut(&'static str)) {
        each(self.name())
    }
    fn read(&self, key: &str) -> Result<Option<u32>, SourceError>;
}

pub struct NoSource;

impl Source for NoSource {
    fn name(&self) -> &'static str {
        "none"
    }
    fn read(&self, _key: &str) -> Result<Option<u32>, SourceError> {
        Ok(None)
    }
}

impl<S: Source + ?Sized> Source for &S {
    fn name(&self) -> &'static str {
        (**self).name()
    }
    fn names(&self, each: &mut dyn FnMut(&'static str)) {
        (**self).names(each)
    }
    fn read(&self, key: &str) -> Result<Option<u32>, SourceError> {
        (**self).read(key)
    }
}

impl<S: Source> Source for Option<S> {
    fn name(&self) -> &'static str {
        self.as_ref().map_or("no store", Source::name)
    }
    fn read(&self, key: &str) -> Result<Option<u32>, SourceError> {
        self.as_ref().map_or(Ok(None), |source| source.read(key))
    }
}

/// `0`'s values, and `1`'s for the keys `0` does not store.
pub struct Layered<A, B>(pub A, pub B);

impl<A: Source, B: Source> Source for Layered<A, B> {
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn names(&self, each: &mut dyn FnMut(&'static str)) {
        self.0.names(each);
        self.1.names(each);
    }
    fn read(&self, key: &str) -> Result<Option<u32>, SourceError> {
        match self.0.read(key)? {
            Some(value) => Ok(Some(value)),
            None => self.1.read(key),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    OutOfRange,
    Inactive,
    Source(SourceError),
    Conflict(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    Board,
    Override,
    Rejected { stored: u32, why: Rejection },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    pub meta: &'static Meta,
    pub default: u32,
    pub value: u32,
    pub provenance: Provenance,
    pub availability: Availability,
}

pub fn resolve_knob<C: 'static>(
    knob: &'static Knob<C>,
    source: &dyn Source,
    config: &mut C,
) -> Setting {
    let default = (knob.get)(config);
    let availability = (knob.available)(config);
    let provenance = match source.read(knob.meta.key) {
        Ok(None) => Provenance::Board,
        Ok(Some(stored)) if stored == default => Provenance::Board,
        Ok(Some(stored)) if !knob.meta.kind.contains(stored) => Provenance::Rejected {
            stored,
            why: Rejection::OutOfRange,
        },
        Ok(Some(stored)) if availability != Availability::Editable => Provenance::Rejected {
            stored,
            why: Rejection::Inactive,
        },
        Ok(Some(stored)) => {
            (knob.set)(config, stored);
            Provenance::Override
        }
        Err(error) => Provenance::Rejected {
            stored: default,
            why: Rejection::Source(error),
        },
    };
    Setting {
        meta: &knob.meta,
        default,
        value: (knob.get)(config),
        provenance,
        availability,
    }
}

/// Apply the stored overrides of `knobs` to `config`, then `check` the
/// whole configuration: if it fails, the configuration is the board's
/// again and every override is rejected with the check's reason. Each
/// knob's outcome goes to `emit`, in order, once the set is decided. A
/// failing source rejects only the knob it was read for. Allocates
/// nothing; the source is read twice.
pub fn resolve_each<C, K>(
    knobs: K,
    source: &dyn Source,
    config: &mut C,
    check: impl FnOnce(&C) -> Result<(), &'static str>,
    mut emit: impl FnMut(Setting),
) where
    C: Clone + 'static,
    K: IntoIterator<Item = &'static Knob<C>> + Clone,
{
    let board = config.clone();
    // Every knob, not until the first override.
    let mut applied = false;
    for knob in knobs.clone() {
        applied |= resolve_knob(knob, source, config).provenance == Provenance::Override;
    }
    let conflict = if applied { check(config).err() } else { None };
    // The outcomes, replayed on the board's values: a knob's default and
    // availability can depend on the knobs before it.
    let mut replay = board.clone();
    for knob in knobs {
        let mut setting = resolve_knob(knob, source, &mut replay);
        if let (Some(why), Provenance::Override) = (conflict, setting.provenance) {
            setting.provenance = Provenance::Rejected {
                stored: setting.value,
                why: Rejection::Conflict(why),
            };
            setting.value = setting.default;
        }
        emit(setting);
    }
    if conflict.is_some() {
        *config = board;
    }
}

#[cfg(feature = "alloc")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub settings: Vec<Setting>,
    /// Knobs skipped because an earlier knob already claimed their key.
    pub duplicates: Vec<&'static Meta>,
}

#[cfg(feature = "alloc")]
impl Report {
    pub const fn new() -> Self {
        Self {
            settings: Vec::new(),
            duplicates: Vec::new(),
        }
    }

    pub fn overrides(&self) -> impl Iterator<Item = &Setting> {
        self.settings
            .iter()
            .filter(|s| s.provenance == Provenance::Override)
    }
}

#[cfg(feature = "alloc")]
pub fn resolve<C: Clone + 'static>(
    knobs: &'static [Knob<C>],
    source: &dyn Source,
    config: &mut C,
    report: &mut Report,
) {
    resolve_checked(knobs, source, config, report, |_| Ok(()));
}

/// [`resolve_each`] into `report`. A knob whose key `report` already has,
/// or an earlier knob of `knobs` has, is left at the board's value and
/// listed in [`Report::duplicates`].
#[cfg(feature = "alloc")]
pub fn resolve_checked<C: Clone + 'static>(
    knobs: &'static [Knob<C>],
    source: &dyn Source,
    config: &mut C,
    report: &mut Report,
    check: impl FnOnce(&C) -> Result<(), &'static str>,
) {
    let mut fresh: Vec<&'static Knob<C>> = Vec::new();
    for knob in knobs {
        let key = knob.meta.key;
        if report.settings.iter().any(|s| s.meta.key == key)
            || fresh.iter().any(|k| k.meta.key == key)
        {
            report.duplicates.push(&knob.meta);
        } else {
            fresh.push(knob);
        }
    }
    resolve_each(fresh.iter().copied(), source, config, check, |setting| {
        report.settings.push(setting)
    });
}
