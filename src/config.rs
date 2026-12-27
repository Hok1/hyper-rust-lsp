use super::*;
use syn::{Meta, Token, punctuated::Punctuated};

/// Host-verified cfg facts for one root package library. Never deserialize from
/// workspace files. Unknown feature selection is distinct from an empty set.
#[derive(Clone, serde::Serialize)]
pub struct TrustedLibraryTarget {
    pub source: String,
    pub package: String,
    pub library: String,
    pub triple: String,
    pub target_os: String,
    pub windows: bool,
    pub test: bool,
    pub features: Option<BTreeSet<String>>,
}
impl TrustedLibraryTarget {
    pub(crate) fn supported(&self) -> bool {
        !self.source.trim().is_empty()
            && matches!(
                (self.triple.as_str(), self.target_os.as_str(), self.windows),
                ("x86_64-pc-windows-msvc", "windows", true)
                    | ("x86_64-unknown-linux-gnu", "linux", false)
            )
    }
}
#[derive(Clone, Default)]
pub(crate) struct Features {
    pub counter: Option<Arc<std::sync::atomic::AtomicUsize>>,
    pub by_crate: Map<String, BTreeSet<String>>,
    pub target: Option<Arc<TrustedLibraryTarget>>,
}
#[derive(Clone, Copy)]
pub(crate) struct Active<'a> {
    pub features: Option<&'a BTreeSet<String>>,
    pub target: Option<&'a TrustedLibraryTarget>,
}

impl Features {
    pub(crate) fn active(&self, module: &str, configured_target: bool) -> Active<'_> {
        let target = self.target.as_deref().filter(|_| configured_target);
        let features = target.and_then(|t| t.features.as_ref()).or_else(|| {
            self.by_crate
                .get(module.split("::").next().unwrap().trim_end_matches("#bin"))
        });
        Active { features, target }
    }
}

impl Active<'_> {
    // Evaluate only the field itself. Keep the original owner and binding
    // attributes visible to the conservative receiver proof.
    pub(crate) fn visible_field(self, attrs: &[syn::Attribute]) -> bool {
        attrs.iter().all(|a| {
            a.path().is_ident("cfg")
                && a.parse_args::<Meta>()
                    .is_ok_and(|m| eval(&m, self) == Some(true))
        })
    }
}

fn eval(meta: &Meta, active: Active<'_>) -> Option<bool> {
    match meta {
        Meta::Path(path) if path.is_ident("windows") => Some(active.target?.windows),
        Meta::Path(path) if path.is_ident("test") => Some(active.target?.test),
        Meta::NameValue(pair) if pair.path.is_ident("target_os") => {
            if let syn::Expr::Lit(expr) = &pair.value
                && let syn::Lit::Str(s) = &expr.lit
            {
                return Some(active.target?.target_os == s.value());
            }
            None
        }
        Meta::NameValue(pair) if pair.path.is_ident("feature") => {
            if let syn::Expr::Lit(expr) = &pair.value
                && let syn::Lit::Str(s) = &expr.lit
            {
                return Some(active.features?.contains(&s.value()));
            }
            None
        }
        Meta::List(group) => {
            let args = group
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .ok()?;
            if group.path.is_ident("not") && args.len() == 1 {
                return Some(!eval(&args[0], active)?);
            }
            let any = group.path.is_ident("any");
            if !any && !group.path.is_ident("all") {
                return None;
            }
            let mut unknown = false;
            for nested in args {
                match eval(&nested, active) {
                    Some(b) if b == any => return Some(any),
                    None => unknown = true,
                    _ => {}
                }
            }
            (!unknown).then_some(!any)
        }
        _ => None,
    }
}

pub(crate) fn select(items: &mut Vec<Item>, active: Active<'_>) {
    items.retain_mut(|item| {
        let attrs = match item {
            Item::Fn(x) => &mut x.attrs,
            Item::Const(x) => &mut x.attrs,
            Item::Type(x) => &mut x.attrs,
            Item::Struct(x) => {
                if let syn::Fields::Named(fields) = &mut x.fields
                    && fields
                        .named
                        .iter()
                        .any(|f| f.attrs.iter().any(|a| a.path().is_ident("cfg")))
                {
                    fields.named = std::mem::take(&mut fields.named)
                        .into_pairs()
                        .filter_map(|mut pair| {
                            select_attrs(&mut pair.value_mut().attrs, active).then_some(pair)
                        })
                        .collect();
                }
                &mut x.attrs
            }
            Item::Trait(x) => &mut x.attrs,
            Item::Enum(x) => &mut x.attrs,
            Item::Use(x) => &mut x.attrs,
            Item::Impl(x) => &mut x.attrs,
            Item::Macro(x) => &mut x.attrs,
            Item::Mod(x) => {
                if let Some((_, children)) = &mut x.content {
                    select(children, active)
                }
                &mut x.attrs
            }
            _ => return true,
        };
        select_attrs(attrs, active)
    });
}

fn select_attrs(attrs: &mut Vec<syn::Attribute>, active: Active<'_>) -> bool {
    let mut enabled = true;
    attrs.retain(|a| {
        if !a.path().is_ident("cfg") {
            return true;
        }
        if let Ok(meta) = a.parse_args::<Meta>()
            && let Some(value) = eval(&meta, active)
        {
            enabled &= value;
            return false;
        }
        true
    });
    enabled
}
