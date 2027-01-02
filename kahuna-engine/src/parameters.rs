//! The parameters of the patch an engine plays, found by their ids.

use eyre::{ensure, eyre, Result};
use kahuna_core::dynamic::{UnitDescription, UnitRegistry};
use kahuna_core::parameters::{ParameterKind, ParameterValue, PatchParameters};
use kahuna_core::PortDirection;
use kahuna_patch::analysis::AnalyzedPatch;
use kahuna_patch::parameters::{AnalyzedParameter, ParameterValues};

pub(crate) struct Parameters {
    /// Id and kind, in the order of the patch.
    declared: Vec<(String, ParameterKind)>,
    values: PatchParameters,
}

impl Parameters {
    /// Every parameter of `patch` at its default. `registry` has the names of the options of its choices.
    pub fn of(patch: &AnalyzedPatch, registry: &UnitRegistry) -> Self {
        Self::new(&patch.parameters, |parameter| options_of(parameter, patch, registry))
    }

    fn new(parameters: &[AnalyzedParameter], options_of: impl Fn(&AnalyzedParameter) -> Options) -> Self {
        let declared = parameters
            .iter()
            .map(|parameter| (parameter.id.clone(), kind_of(&parameter.values, options_of(parameter))))
            .collect::<Vec<_>>();
        let values = PatchParameters::new(declared.iter().map(|(_, kind)| *kind));
        Self { declared, values }
    }

    pub fn values(&self) -> PatchParameters {
        self.values.clone()
    }

    /// Takes over the values of the parameters that `previous` has with the same default. A changed default
    /// is meant to be heard, so it wins over the value that was set.
    pub fn keep_values_of(&self, previous: &Parameters) {
        for (index, (id, kind)) in self.declared.iter().enumerate() {
            let same = previous.find(id).filter(|(_, other)| starts_alike(*other, *kind));
            if let Some((old_index, _)) = same {
                self.values.set(index, previous.values.value(old_index));
            }
        }
    }

    pub fn set(&self, id: &str, value: ParameterValue) -> Result<()> {
        let (index, _) = self.find(id).ok_or_else(|| eyre!("the patch has no parameter '{id}'"))?;
        ensure!(self.values.set(index, value), "parameter '{id}' cannot be set to {value:?}");
        Ok(())
    }

    fn find(&self, id: &str) -> Option<(usize, ParameterKind)> {
        let index = self.declared.iter().position(|(declared, _)| declared == id)?;
        Some((index, self.declared[index].1))
    }
}

type Options = &'static [&'static str];

/// Empty for a parameter that is no choice, and for a unit this host doesn't have, which the planner reports.
fn options_of(parameter: &AnalyzedParameter, patch: &AnalyzedPatch, registry: &UnitRegistry) -> Options {
    let unit = patch.nodes.iter().find(|node| node.id == parameter.node).and_then(|node| node.unit.as_deref());
    let Some(UnitDescription::Unit { ports, choices, .. } | UnitDescription::Region { ports, choices, .. }) =
        unit.and_then(|unit| registry.find(unit))
    else {
        return &[];
    };
    ports
        .iter()
        .filter(|port| port.direction == PortDirection::Input)
        .zip(choices)
        .find(|(port, _)| port.name == parameter.port)
        .and_then(|(_, choices)| *choices)
        .map_or(&[], |choices| choices.options)
}

fn kind_of(values: &ParameterValues, options: Options) -> ParameterKind {
    match *values {
        // the engine has no use for the unit
        ParameterValues::Number { default, range, skew, .. } => ParameterKind::Number { default, range, skew, unit: None },
        ParameterValues::Toggle { default } => ParameterKind::Toggle { default },
        ParameterValues::Choice { default, .. } => ParameterKind::Choice { default, options },
    }
}

/// The same default, for a choice among the same options.
fn starts_alike(previous: ParameterKind, next: ParameterKind) -> bool {
    let same_options = match (previous, next) {
        (ParameterKind::Choice { options: previous, .. }, ParameterKind::Choice { options: next, .. }) => previous == next,
        _ => true,
    };
    same_options && default_of(previous) == default_of(next)
}

fn default_of(kind: ParameterKind) -> ParameterValue {
    match kind {
        ParameterKind::Number { default, .. } => ParameterValue::Number(default),
        ParameterKind::Toggle { default } => ParameterValue::Toggle(default),
        ParameterKind::Choice { default, .. } => ParameterValue::Choice { choice: default },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_value_stays_while_the_default_does() {
        let previous = Parameters::new(&[number("cutoff", 500.0), number("level", 1.0)], |_| &[]);
        previous.set("cutoff", ParameterValue::Number(100.0)).unwrap();
        previous.set("level", ParameterValue::Number(2.0)).unwrap();

        // 'level' has a new default, and both have moved
        let next = Parameters::new(&[number("level", 3.0), number("cutoff", 500.0)], |_| &[]);
        next.keep_values_of(&previous);

        assert_eq!(next.values().number(0), 3.0);
        assert_eq!(next.values().number(1), 100.0);
    }

    fn number(id: &str, default: f32) -> AnalyzedParameter {
        AnalyzedParameter {
            id: id.to_string(),
            name: id.to_string(),
            node: "node".to_string(),
            port: id.to_string(),
            index: None,
            values: ParameterValues::Number { default, range: [0.0, 1000.0], skew: 1.0, unit: None },
        }
    }
}
