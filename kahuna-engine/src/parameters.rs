//! The parameters of the patch an engine plays, found by their ids.

use eyre::{ensure, eyre, Result};
use kahuna_core::parameters::{ParameterKind, ParameterValue, PatchParameters};
use kahuna_patch::parameters::{AnalyzedParameter, ParameterValues};

pub(crate) struct Parameters {
    /// Id and kind, in the order of the patch.
    declared: Vec<(String, ParameterKind)>,
    values: PatchParameters,
}

impl Parameters {
    /// Every parameter of `patch` at its default.
    pub fn new(parameters: &[AnalyzedParameter]) -> Self {
        let declared = parameters.iter().map(|parameter| (parameter.id.clone(), kind_of(&parameter.values))).collect::<Vec<_>>();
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
            let same = previous.find(id).filter(|(_, other)| default_of(*other) == default_of(*kind));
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

fn kind_of(values: &ParameterValues) -> ParameterKind {
    match *values {
        // the engine has no use for the unit
        ParameterValues::Number { default, range, skew, .. } => ParameterKind::Number { default, range, skew, unit: None },
        ParameterValues::Toggle { default } => ParameterKind::Toggle { default },
    }
}

fn default_of(kind: ParameterKind) -> ParameterValue {
    match kind {
        ParameterKind::Number { default, .. } => ParameterValue::Number(default),
        ParameterKind::Toggle { default } => ParameterValue::Toggle(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_value_stays_while_the_default_does() {
        let previous = Parameters::new(&[number("cutoff", 500.0), number("level", 1.0)]);
        previous.set("cutoff", ParameterValue::Number(100.0)).unwrap();
        previous.set("level", ParameterValue::Number(2.0)).unwrap();

        // 'level' has a new default, and both have moved
        let next = Parameters::new(&[number("level", 3.0), number("cutoff", 500.0)]);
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
