//! Measuring instruments for the scope of Procerion Logic Studio (the package
//! `org.procerion.instruments`), each a tool that talks `plc_runtime_client::instrument`.
//! First comes one that is simulated, to try the scope without any equipment.
pub mod simulated;

/// The texts in Norwegian, English, German and French.
pub const CATALOG: &str = include_str!("translations.tsv");

/// Puts the texts in the language asked for; English when it is not known.
fn speak(language: &str) {
    procerion_i18n::set_code(language);
}

#[cfg(test)]
mod tests;
