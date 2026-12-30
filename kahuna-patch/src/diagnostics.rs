//! What is wrong with a patch, in a form tools can place on a node, a port or a cable.

use std::fmt;

use serde::Serialize;

use crate::patch_graph::Edge;

/// Everything found in a patch, in the order it was found. Returned as an error, at least one of them is one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Diagnostics(pub Vec<Diagnostic>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: DiagnosticCode,
    pub message: String,
    /// The node this is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// The port of `node` this is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    /// The edge this is about, as its ends are written in the patch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge: Option<EdgeLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EdgeLocation {
    pub from: String,
    pub to: String,
}

/// An error keeps the patch from being compiled or played, a warning does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    InvalidJson,
    InvalidPatch,
    InvalidNode,
    InvalidEdge,
    InvalidDefault,
    InvalidParameter,
    DuplicateParameterId,
    DuplicateNodeId,
    InvalidNodeId,
    UnknownNode,
    UnknownPort,
    UnknownUnit,
    WrongUnitKind,
    InvalidLanes,
    InvalidPlacement,
    UnreadableLanes,
    Cycle,
    TypeMismatch,
    MissingConnection,
    TooManyConnections,
    InvalidIndex,
    InvalidModulation,
    AveragedEvents,
    DefaultOutOfRange,
    RangeExceeded,
    ParameterWithoutEffect,
    ParameterOutOfRange,
}

impl Diagnostic {
    /// An error.
    pub fn new(code: DiagnosticCode, message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, code, message: message.into(), node: None, port: None, edge: None }
    }

    pub fn warning(code: DiagnosticCode, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, ..Self::new(code, message) }
    }

    pub fn at_node(self, node: &str) -> Self {
        Self { node: Some(node.to_string()), ..self }
    }

    pub fn at_port(self, node: &str, port: &str) -> Self {
        Self { port: Some(port.to_string()), ..self.at_node(node) }
    }

    pub fn at_edge(self, edge: &Edge) -> Self {
        let location = EdgeLocation { from: edge.from.to_string(), to: edge.to.to_string() };
        Self { edge: Some(location), ..self }
    }
}

/// The message, marked if it is only a warning.
impl fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.severity {
            Severity::Error => formatter.write_str(&self.message),
            Severity::Warning => write!(formatter, "warning: {}", self.message),
        }
    }
}

/// One message per line.
impl fmt::Display for Diagnostics {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let messages = self.0.iter().map(ToString::to_string).collect::<Vec<_>>();
        formatter.write_str(&messages.join("\n"))
    }
}

impl std::error::Error for Diagnostics {}
