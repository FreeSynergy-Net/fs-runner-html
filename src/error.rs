//! Problems of the contract `render.capnp`, as plain Rust values.
//!
//! Pattern: Value object - one value for an error that stops the picture and for a warning that does not (the contract uses
//! the same `Problem` for both); the engine and the transport never see each other's types.

use fs_interfaces::common_capnp::UNSUPPORTED_PROBLEM_TYPE;
use fs_interfaces::render_capnp::{
    DEADLINE_PROBLEM_TYPE, INVALID_REQUEST_PROBLEM_TYPE, OUTSIDE_ROOT_PROBLEM_TYPE,
    TOO_LARGE_PROBLEM_TYPE,
};

/// Which of the five problem types of the contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 400, `invalidRequestProblemType`.
    Invalid,
    /// 403, `outsideRootProblemType`.
    OutsideRoot,
    /// 413, `tooLargeProblemType`.
    TooLarge,
    /// 504, `deadlineProblemType`.
    Deadline,
    /// 501, `unsupportedProblemType` of `common.capnp`.
    Unsupported,
}

/// A problem: what went wrong (`kind`) and a sentence that says where (`detail`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderError {
    /// The problem type.
    pub kind: Kind,
    /// Text for people; for `Unsupported` it is the capability id (`render.html.net`).
    pub detail: String,
}

impl RenderError {
    /// A new problem.
    pub fn new(kind: Kind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    /// 400.
    pub fn invalid(detail: impl Into<String>) -> Self {
        Self::new(Kind::Invalid, detail)
    }

    /// 403.
    pub fn outside_root(detail: impl Into<String>) -> Self {
        Self::new(Kind::OutsideRoot, detail)
    }

    /// 413.
    pub fn too_large(detail: impl Into<String>) -> Self {
        Self::new(Kind::TooLarge, detail)
    }

    /// 504: the render took longer than the deadline.
    pub fn deadline(detail: impl Into<String>) -> Self {
        Self::new(Kind::Deadline, detail)
    }

    #[must_use]
    /// 501 for a capability that is never offered (`render.html.net`, `render.html.script`).
    pub fn unsupported(capability: &str) -> Self {
        Self::new(Kind::Unsupported, capability)
    }

    /// The `type` member (a provider always sets it).
    #[must_use]
    pub fn type_uri(&self) -> &'static str {
        match self.kind {
            Kind::Invalid => INVALID_REQUEST_PROBLEM_TYPE,
            Kind::OutsideRoot => OUTSIDE_ROOT_PROBLEM_TYPE,
            Kind::TooLarge => TOO_LARGE_PROBLEM_TYPE,
            Kind::Deadline => DEADLINE_PROBLEM_TYPE,
            Kind::Unsupported => UNSUPPORTED_PROBLEM_TYPE,
        }
    }

    /// The HTTP status of the problem type.
    #[must_use]
    pub fn status(&self) -> u16 {
        match self.kind {
            Kind::Invalid => 400,
            Kind::OutsideRoot => 403,
            Kind::TooLarge => 413,
            Kind::Deadline => 504,
            Kind::Unsupported => 501,
        }
    }

    /// A short title.
    #[must_use]
    pub fn title(&self) -> &'static str {
        match self.kind {
            Kind::Invalid => "invalid request",
            Kind::OutsideRoot => "outside the root",
            Kind::TooLarge => "too large",
            Kind::Deadline => "deadline exceeded",
            Kind::Unsupported => "not supported",
        }
    }
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({}): {}", self.title(), self.status(), self.detail)
    }
}

impl std::error::Error for RenderError {}
