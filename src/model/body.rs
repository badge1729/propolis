//! Only the editing and persistence boundaries accept a flat set of fields.
use super::{Draft, Kind, Record};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize, ser::SerializeMap};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Hash)]
pub struct Statement {
    pub formal: String,
    pub modules: Vec<String>,
}

/// Problems and arguments retain their historical storage identities.
/// Lean source may be explicitly labelled or implicit in the record kind.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Hash)]
#[serde(try_from = "Fields")]
pub enum Body {
    #[default]
    Document,
    Argument,
    Problem(Statement),
    Statement(Statement),
    Definition {
        explicit_lean: bool,
    },
    Proof {
        name: String,
        explicit_lean: bool,
    },
    Program {
        language: String,
        witness: Option<Value>,
    },
}

impl Body {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Document => Kind::Document,
            Self::Argument => Kind::Argument,
            Self::Problem(_) => Kind::Problem,
            Self::Statement(_) => Kind::Statement,
            Self::Definition { .. } => Kind::Definition,
            Self::Proof { .. } => Kind::Proof,
            Self::Program { .. } => Kind::Program,
        }
    }
    pub(crate) fn statement(&self) -> Option<&Statement> {
        match self {
            Self::Problem(s) | Self::Statement(s) => Some(s),
            _ => None,
        }
    }
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Proof { name, .. } => name,
            _ => "",
        }
    }
    pub(crate) fn language(&self) -> &str {
        match self {
            Self::Program { language, .. } => language,
            Self::Definition {
                explicit_lean: true,
            }
            | Self::Proof {
                explicit_lean: true,
                ..
            } => "lean",
            _ => "",
        }
    }
    pub(crate) fn witness(&self) -> Option<&Value> {
        match self {
            Self::Program { witness, .. } => witness.as_ref(),
            _ => None,
        }
    }
}

impl Record {
    pub fn kind(&self) -> Kind {
        self.body.kind()
    }
    pub fn formal(&self) -> &str {
        self.body.statement().map_or("", |s| &s.formal)
    }
    pub fn modules(&self) -> &[String] {
        self.body.statement().map_or(&[], |s| &s.modules)
    }
    pub fn name(&self) -> &str {
        self.body.name()
    }
    pub fn language(&self) -> &str {
        self.body.language()
    }
    pub fn witness(&self) -> Option<&Value> {
        self.body.witness()
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Fields {
    pub kind: Kind,
    pub formal: String,
    pub modules: Vec<String>,
    pub name: String,
    pub language: String,
    pub witness: Option<Value>,
}

impl TryFrom<Fields> for Body {
    type Error = anyhow::Error;
    fn try_from(f: Fields) -> Result<Self> {
        let mut body = Self::default();
        body.apply(
            f.kind,
            &Draft {
                formal: Some(f.formal),
                modules: Some(f.modules),
                name: Some(f.name),
                language: Some(f.language),
                witness: f.witness,
                ..Default::default()
            },
        )?;
        Ok(body)
    }
}

impl Body {
    pub(super) fn apply(&mut self, kind: Kind, d: &Draft) -> Result<()> {
        let lang = d.language.as_deref().unwrap_or_default();
        ensure!(
            kind == Kind::Program
                || lang.is_empty()
                || (lang == "lean" && matches!(kind, Kind::Proof | Kind::Definition)),
            "language belongs to experiments"
        );
        ensure!(
            kind == Kind::Program || d.witness.is_none(),
            "A witness requires a program, a statement input and an explicit scope"
        );
        ensure!(
            kind == Kind::Proof || d.name.as_deref().is_none_or(str::is_empty),
            "Only a proof may have a Lean declaration name"
        );
        ensure!(
            matches!(kind, Kind::Problem | Kind::Statement)
                || (d.formal.as_deref().is_none_or(|s| s.trim().is_empty())
                    && d.modules.as_ref().is_none_or(Vec::is_empty)),
            "Set the formal proposition and modules on a problem or statement"
        );
        if self.kind() != kind {
            *self = kind.into();
        }
        match self {
            Self::Statement(s) | Self::Problem(s) => {
                if let Some(text) = &d.formal {
                    if text.trim().is_empty() {
                        s.formal.clear()
                    } else {
                        s.formal.clone_from(text);
                    }
                }
                if let Some(modules) = &d.modules {
                    s.modules.clone_from(modules);
                }
            }
            Self::Proof {
                name,
                explicit_lean,
            } => {
                if let Some(n) = &d.name {
                    name.clone_from(n);
                }
                if d.language.is_some() {
                    *explicit_lean = lang == "lean";
                }
            }
            Self::Definition { explicit_lean } => {
                if d.language.is_some() {
                    *explicit_lean = lang == "lean";
                }
            }
            Self::Program { language, witness } => {
                if let Some(l) = &d.language {
                    language.clone_from(l);
                }
                if d.witness.is_some() {
                    witness.clone_from(&d.witness);
                }
            }
            Self::Document | Self::Argument => {}
        }
        Ok(())
    }
}

// Preserve the original flat SQLite and JSON contract without cloning large fields.
impl Serialize for Body {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        let statement = self.statement();
        map.serialize_entry("kind", &self.kind())?;
        map.serialize_entry("formal", statement.map_or("", |s| s.formal.as_str()))?;
        map.serialize_entry(
            "modules",
            statement.map_or(&[][..], |s| s.modules.as_slice()),
        )?;
        map.serialize_entry("name", self.name())?;
        map.serialize_entry("language", self.language())?;
        if let Some(witness) = self.witness() {
            map.serialize_entry("witness", witness)?;
        }
        map.end()
    }
}

impl From<Kind> for Body {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Problem => Self::Problem(Default::default()),
            Kind::Statement => Self::Statement(Default::default()),
            Kind::Document => Self::Document,
            Kind::Argument => Self::Argument,
            Kind::Definition => Self::Definition {
                explicit_lean: false,
            },
            Kind::Proof => Self::Proof {
                name: String::new(),
                explicit_lean: false,
            },
            Kind::Program => Self::Program {
                language: String::new(),
                witness: None,
            },
        }
    }
}
#[cfg(test)]
impl Record {
    pub(crate) fn statement_mut(&mut self) -> &mut Statement {
        match &mut self.body {
            Body::Problem(s) | Body::Statement(s) => s,
            _ => panic!("Expected a statement"),
        }
    }
}

#[test]
fn bodies_preserve_flat_records_through_storage_and_editing() -> Result<()> {
    use serde_json::json;
    for fields in [
        json!({"kind":"note"}),
        json!({"kind":"argument"}),
        json!({"kind":"problem","formal":"True","modules":["Std"]}),
        json!({"kind":"statement","formal":"False"}),
        json!({"kind":"definition","language":"lean"}),
        json!({"kind":"proof","name":"myProof","language":"lean"}),
        json!({"kind":"experiment","language":"python","witness":{"n":7}}),
    ] {
        let mut record: Record = serde_json::from_value(fields.clone())?;
        record.body.apply(record.kind(), &Draft::default())?;
        let encoded = serde_json::to_value(&record)?;
        assert!(encoded.get("body").is_none());
        for (key, value) in fields.as_object().unwrap() {
            assert_eq!(&encoded[key], value);
        }
        let decoded: Record = serde_json::from_value(encoded.clone())?;
        assert_eq!(serde_json::to_value(decoded)?, encoded);
    }
    for invalid in [
        json!({"kind":"note","name":"myProof"}),
        json!({"kind":"proof","witness":42}),
        json!({"kind":"definition","language":"python"}),
        json!({"kind":"experiment","formal":"True"}),
        json!({"kind":"proof","modules":["Std"]}),
    ] {
        assert!(serde_json::from_value::<Record>(invalid).is_err());
    }
    Ok(())
}
