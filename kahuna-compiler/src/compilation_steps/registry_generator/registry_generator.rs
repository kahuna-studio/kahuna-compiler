//! Generates the unit registry of a host that runs patches without compiling them: it maps every unit
//! of the catalog, as patches refer to it, to the unit's description (see `kahuna_core::dynamic`).

use eyre::{Result, WrapErr};
use proc_macro2::TokenStream;
use quote::quote;

use kahuna_patch::catalog::{Arity, CallStyle, StaticCatalog, UnitSpec};
use kahuna_unit_syntax::operator_unit_function;

pub fn generate_registry_source(catalog: &StaticCatalog) -> Result<String> {
  let entries = catalog
    .units()
    .into_iter()
    .filter(|(_, spec)| has_description(spec))
    .map(|(unit, spec)| emit_entry(unit, spec))
    .collect::<Result<Vec<_>>>()?;

  let tokens = quote! {
      /// Every unit of the libraries compiled into this host.
      pub fn unit_registry() -> kahuna_core::dynamic::UnitRegistry {
          kahuna_core::dynamic::UnitRegistry::new([#(#entries),*])
      }
  };
  let file = syn::parse2::<syn::File>(tokens).wrap_err("generated tokens are not valid Rust")?;
  Ok(prettyplease::unparse(&file))
}

/// The unit macros give operators that take a list of values no description: patches can't use them yet.
fn has_description(spec: &UnitSpec) -> bool {
  !matches!(spec.call_style, CallStyle::ValueOperator { fold: false })
    || spec.inputs.iter().all(|port| port.arity != Arity::Variadic)
}

fn emit_entry(unit: &str, spec: &UnitSpec) -> Result<TokenStream> {
  let description = match spec.call_style {
    CallStyle::Module | CallStyle::Converter | CallStyle::Region => {
      let unit_type = parse_path(&spec.type_path)?;
      quote!(<#unit_type as kahuna_core::dynamic::DescribedUnit>::description())
    }
    CallStyle::ValueOperator { .. } => {
      let function = parse_path(&operator_unit_function(&spec.type_path))?;
      quote!(#function())
    }
  };

  Ok(quote!((#unit, #description)))
}

fn parse_path(path: &str) -> Result<syn::Path> {
  syn::parse_str(path).wrap_err_with(|| format!("'{path}' is not a valid Rust path"))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::compilation_steps::library_resolver::library_resolver::test_support::std_catalog;

  /// The registry of `kahuna-std`. `tests/registry.rs` compiles and runs it.
  const EXPECTED: &str = include_str!("../../../tests/fixtures/registry/kahuna-std.rs");

  #[test]
  fn generates_the_registry_of_the_standard_library() {
    let source = generate_registry_source(std_catalog()).unwrap();

    if source != EXPECTED.replace("\r\n", "\n") {
      let actual = std::env::temp_dir().join("kahuna-std-registry.rs");
      std::fs::write(&actual, &source).unwrap();
      panic!(
        "the registry differs from tests/fixtures/registry/kahuna-std.rs; if that is intended, copy {} over it",
        actual.display()
      );
    }
  }
}
