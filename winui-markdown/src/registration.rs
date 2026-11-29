//! The component's XAML type table: both controls and their dependency properties.
//!
//! XAML finds a component's types through the `XamlMetaDataProvider` runtime class; the
//! provider answers from this one table, so adding a control means adding one row here.

use crate::xaml::{ControlType, MetadataProvider};
use windows_core::*;

pub(crate) static TYPES: &[ControlType] = &[
    ControlType {
        name: crate::properties::CLASS_NAME,
        base: "Microsoft.UI.Xaml.Controls.Control",
        activate: || crate::control::activate(),
        members: crate::properties::MEMBERS,
    },
    ControlType {
        name: crate::markdown_view::properties::CLASS_NAME,
        base: "Microsoft.UI.Xaml.Controls.Control",
        activate: || crate::markdown_view::control::activate(),
        members: crate::markdown_view::properties::MEMBERS,
    },
];

pub(crate) static PROVIDER: MetadataProvider = MetadataProvider::new(TYPES);

/// Registers every dependency property; idempotent, so every entry point can call it.
pub(crate) fn ensure_properties() -> Result<()> {
    PROVIDER.register_dependency_properties()
}
