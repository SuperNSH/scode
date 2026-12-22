
use nsh_core::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use smallvec::SmallVec;

/// PathBuf field.
#[derive(JsObject)]
pub struct PathField {
    /// p
    pub path: PathBuf,
}

/// Duration field.
#[derive(JsObject)]
pub struct DurationField {
    /// d
    pub timeout: Duration,
}

/// Arc str field.
#[derive(JsObject)]
pub struct ArcStrField {
    /// t
    pub text: Arc<str>,
}

/// Box str field.
#[derive(JsObject)]
pub struct BoxStrField {
    /// t
    pub text: Box<str>,
}

/// char field.
#[derive(JsObject)]
pub struct CharField {
    /// c
    pub ch: char,
}

/// u8 field.
#[derive(JsObject)]
pub struct U8Field {
    /// s
    pub severity: u8,
}

/// Tuple pair field.
#[derive(JsObject)]
pub struct TupleField {
    /// p
    pub pair: (u32, u32),
}

/// SmallVec field.
#[derive(JsObject)]
pub struct SmallVecField {
    /// e
    pub edits: SmallVec<[u32; 2]>,
}

/// Vec of tuples field.
#[derive(JsObject)]
pub struct VecTupleField {
    /// i
    pub items: Vec<(usize, f32)>,
}

/// SystemTime field, expected to pass.
#[derive(JsObject)]
pub struct TimeField {
    /// at
    pub at: SystemTime,
}

/// Tuple variant enum.
#[derive(JsObject)]
#[prop(tag = "kind")]
pub enum TupleEnum {
    /// v
    Edits {
        /// xs
        values: Vec<u32>,
    },
    /// w
    One(u32),
}

/// Unit enum without tag.
#[derive(JsObject)]
pub enum UnitEnum {
    /// a
    Alpha,
    /// b
    Beta,
}

/// Tuple struct.
#[derive(JsObject)]
pub struct Newtype(pub u64);
