use std::path::Path;

use metadata::reader::{File, Index, TypeDef};
use metadata::{HasAttributes, Type, TypeAttributes};
use windows_metadata as metadata;

#[derive(Clone, Debug)]
pub struct TypeInfo {
    pub full_name: String,
    pub base: Option<String>,
    pub is_collection: bool,
    pub is_dictionary: bool,
    pub is_constructible: bool,
    pub is_markup_extension: bool,
}

pub struct Schema {
    index: Index,
}

impl Schema {
    pub fn new(winmd: &Path) -> Result<Self, String> {
        let file = File::read(winmd).ok_or_else(|| format!("cannot read `{}`", winmd.display()))?;
        Ok(Self {
            index: Index::new(vec![file]),
        })
    }

    pub fn resolve(&self, full_name: &str) -> TypeInfo {
        if let Some((namespace, name)) = full_name.rsplit_once('.')
            && let Some(def) = self.index.get(namespace, name).next()
        {
            return self.info(def);
        }
        stub(full_name)
    }

    fn info(&self, def: TypeDef<'_>) -> TypeInfo {
        let full_name = format!("{}.{}", def.namespace(), def.name());
        let base = def
            .extends()
            .map(|base| format!("{}.{}", base.namespace(), base.name()));

        let mut is_collection = false;
        let mut is_dictionary = false;
        for implementation in def.interface_impls() {
            match implementation.interface(&[]) {
                Type::ClassName(name) | Type::ValueName(name)
                    if name.namespace == "Windows.Foundation.Collections" =>
                {
                    match name
                        .name
                        .trim_end_matches(|c: char| c == '`' || c.is_ascii_digit())
                    {
                        "IVector" | "IVectorView" | "IIterable" => is_collection = true,
                        "IMap" | "IMapView" => is_dictionary = true,
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        let is_abstract = def.flags().contains(TypeAttributes::Abstract);
        let is_constructible = def.category() == metadata::reader::TypeCategory::Class
            && !is_abstract
            && (def.has_attribute("ActivatableAttribute") || def.has_attribute("StaticAttribute"));
        let is_markup_extension =
            base.as_deref() == Some("Microsoft.UI.Xaml.Markup.MarkupExtension");

        TypeInfo {
            full_name,
            base,
            is_collection,
            is_dictionary,
            is_constructible,
            is_markup_extension,
        }
    }
}

fn stub(full_name: &str) -> TypeInfo {
    TypeInfo {
        full_name: full_name.to_string(),
        base: None,
        is_collection: false,
        is_dictionary: false,
        is_constructible: true,
        is_markup_extension: false,
    }
}
