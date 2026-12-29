//! Measuring instruments for the scope of Procerion Logic Studio (the package
//! `org.procerion.instruments`), each a tool that talks `plc_runtime_client::instrument`.
//! SCPI and Modbus over the network or a serial port, and one that is simulated, to try the scope
//! without any equipment. They only ask; nothing is written to an instrument.
use plc_runtime_client::instrument::Samples;

mod link;
pub mod modbus;
pub mod scpi;
pub mod simulated;
mod visa;

/// The texts in Norwegian, English, German and French.
pub const CATALOG: &str = include_str!("translations.tsv");

/// Puts the texts in the language asked for; English when it is not known.
fn speak(language: &str) {
    procerion_i18n::set_code(language);
}

/// What was asked for at `asked` and answered at `answered`: measured somewhere between.
fn one_row(asked: f64, answered: f64, values: Vec<f64>) -> Samples {
    Samples {
        times_s: vec![(asked + answered) / 2.],
        values: values.into_iter().map(|v| vec![v]).collect(),
        uncertainty_s: (answered - asked) / 2.,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests;
