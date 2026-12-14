#[derive(Debug, PartialEq, Clone, Copy)]
pub enum TypeCategory {
    Interface,
    Class,
    Enum,
    Struct,
    Delegate,
    Attribute,
}
