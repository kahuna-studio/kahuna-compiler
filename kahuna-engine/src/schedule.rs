//! Everything an engine runs in a block, and how one such schedule replaces another.

use kahuna_core::dynamic::{Choices, DynamicUnit, Wire};
use kahuna_core::io_nodes::{AudioInputNode, AudioOutputNode, MidiInputNode, MidiOutputNode};
use kahuna_core::parameters::{ParameterValue, PatchParameters};

use crate::step::Step;

/// The wires, instances and steps of a patch.
pub(crate) struct Schedule {
    pub wires: Vec<Wire>,
    pub instances: Vec<Instance>,
    pub steps: Vec<Step>,
    pub parameters: PatchParameters,
    /// The wires that carry a parameter.
    pub parameter_wires: Vec<ParameterWire>,
    pub takeover: Takeover,
}

/// A wire with one lane that holds the value of the parameter `index`.
pub(crate) struct ParameterWire {
    pub wire: usize,
    pub index: usize,
    /// Wires of an enum type only.
    pub choices: Option<Choices>,
}

/// An instance of a node, which lives on when the patch changes.
pub(crate) enum Instance {
    /// The place of an instance that comes from the schedule before.
    Vacant,
    Unit(Box<dyn DynamicUnit>),
    MidiIn(Box<dyn MidiInputNode>),
    MidiOut(Box<dyn MidiOutputNode>),
    AudioIn(Box<dyn AudioInputNode>),
    AudioOut(Box<dyn AudioOutputNode>),
}

/// What a schedule needs from the one it replaces.
#[derive(Default)]
pub(crate) struct Takeover {
    /// Instances that stay: the slot in the replaced schedule and the slot in the new one.
    pub instances: Vec<(usize, usize)>,
    /// Output wires of the nodes that stay, as `instances`.
    pub wires: Vec<(usize, usize)>,
    /// Slots of audio and MIDI outputs that the new schedule no longer has.
    pub removed_outputs: Vec<usize>,
}

impl Schedule {
    pub fn run(&mut self, frames: usize) {
        // Read once per block, as generated code does.
        for &ParameterWire { wire, index, choices } in &self.parameter_wires {
            match self.parameters.value(index) {
                ParameterValue::Number(number) => self.wires[wire].parameters_mut::<f32>()[0] = number,
                ParameterValue::Toggle(flag) => self.wires[wire].parameters_mut::<bool>()[0] = flag,
                ParameterValue::Choice { choice } => {
                    if let Some(choices) = choices {
                        choices.write(&mut self.wires[wire], choice);
                    }
                }
            }
        }
        for step in &mut self.steps {
            step.run(&mut self.wires, &mut self.instances, frames);
        }
    }

    /// Moves what stays out of `replaced`, which must be the schedule this one was planned against.
    pub fn take_over(&mut self, replaced: &mut Schedule) {
        for &(from, to) in &self.takeover.instances {
            std::mem::swap(&mut replaced.instances[from], &mut self.instances[to]);
        }
        for &(from, to) in &self.takeover.wires {
            std::mem::swap(&mut replaced.wires[from], &mut self.wires[to]);
        }
        // A device would go on playing the last block, or the held notes, of an output that nothing
        // writes to anymore.
        for &slot in &self.takeover.removed_outputs {
            match &mut replaced.instances[slot] {
                Instance::AudioOut(node) => node.process(&[], &[]),
                Instance::MidiOut(node) => node.release(),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use kahuna_core::dynamic::WireType;

    use super::*;

    #[test]
    fn a_kept_output_wire_keeps_its_value() {
        let mut replaced = schedule_with_wire(440.0, Takeover::default());
        let mut next = schedule_with_wire(0.0, Takeover { wires: vec![(0, 0)], ..Takeover::default() });

        next.take_over(&mut replaced);

        assert_eq!(next.wires[0].parameters::<f32>(), [440.0]);
    }

    fn schedule_with_wire(value: f32, takeover: Takeover) -> Schedule {
        let mut wire = WireType::parameter::<f32>().create(1, 0);
        wire.parameters_mut::<f32>()[0] = value;
        Schedule {
            wires: vec![wire],
            instances: Vec::new(),
            steps: Vec::new(),
            parameters: PatchParameters::default(),
            parameter_wires: Vec::new(),
            takeover,
        }
    }
}
