use std::borrow::Cow;
use std::fmt;
use std::ops::Deref;
use std::sync::LazyLock;

use regex::RegexSet;
use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("unsupported record version")]
    Version,
    #[error("value exceeds its size limit")]
    Size,
    #[error("value has an invalid format")]
    Format,
    #[error("value contains private data")]
    PrivateData,
}

pub type ValidationResult<T> = Result<T, ValidationError>;

static PRIVATE_PATTERNS: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"(?i)(?:gh[pousr]_|github_pat_)[a-z0-9_]{20,}",
        r"(?i)(?:sk-|xox[abprs]-)[a-z0-9_-]{20,}",
        r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
        r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----",
        r"eyJ[a-zA-Z0-9_-]+\.eyJ[a-zA-Z0-9_-]+\.[a-zA-Z0-9_-]+",
        r"(?i)authorization\s*:\s*bearer\s+\S+",
        r#"(?i)\b(?:api[_-]?key|password|secret|token)\s*[:=]\s*["']?[a-f0-9]{40,}\b"#,
        r"(?i)[a-z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+",
    ])
    .expect("valid private value patterns")
});

pub fn reject_secret_like(value: &str) -> ValidationResult<()> {
    if PRIVATE_PATTERNS.is_match(value) {
        Err(ValidationError::PrivateData)
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct Version;

impl TryFrom<u32> for Version {
    type Error = ValidationError;

    fn try_from(value: u32) -> ValidationResult<Self> {
        if value == 1 {
            Ok(Self)
        } else {
            Err(ValidationError::Version)
        }
    }
}

impl From<Version> for u32 {
    fn from(_: Version) -> Self {
        1
    }
}

impl JsonSchema for Version {
    fn schema_name() -> Cow<'static, str> {
        "Version".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "integer", "const": 1})
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Label(String);

impl Label {
    pub fn new(value: impl Into<String>) -> ValidationResult<Self> {
        let value = value.into();
        validate_label(&value, 40)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for Label {
    type Err = ValidationError;

    fn from_str(value: &str) -> ValidationResult<Self> {
        Self::new(value)
    }
}

impl TryFrom<String> for Label {
    type Error = ValidationError;

    fn try_from(value: String) -> ValidationResult<Self> {
        Self::new(value)
    }
}

impl From<Label> for String {
    fn from(value: Label) -> Self {
        value.0
    }
}

impl fmt::Display for Label {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for Label {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl JsonSchema for Label {
    fn schema_name() -> Cow<'static, str> {
        "Label".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "minLength": 1, "maxLength": 40, "pattern": "^[a-z0-9._-]+$"})
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LaneId(String);

impl LaneId {
    pub fn new(value: impl Into<String>) -> ValidationResult<Self> {
        let value = value.into();
        validate_label(&value, 64)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for LaneId {
    type Err = ValidationError;

    fn from_str(value: &str) -> ValidationResult<Self> {
        Self::new(value)
    }
}

impl TryFrom<String> for LaneId {
    type Error = ValidationError;

    fn try_from(value: String) -> ValidationResult<Self> {
        Self::new(value)
    }
}

impl From<LaneId> for String {
    fn from(value: LaneId) -> Self {
        value.0
    }
}

impl fmt::Display for LaneId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for LaneId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl JsonSchema for LaneId {
    fn schema_name() -> Cow<'static, str> {
        "LaneId".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "minLength": 1, "maxLength": 64, "pattern": "^[a-z0-9._-]+$"})
    }
}

fn validate_label(value: &str, max: usize) -> ValidationResult<()> {
    if !(1..=max).contains(&value.len())
        || !value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_' | b'.')
        })
    {
        return Err(ValidationError::Format);
    }
    reject_secret_like(value)
}

impl From<Label> for LaneId {
    fn from(label: Label) -> Self {
        Self(label.0)
    }
}

fn display_character(character: char) -> bool {
    character == '\n'
        || (!character.is_control()
            && !matches!(
                character,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{206f}'
            ))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Text<const MAX: usize>(UntrustedText);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UntrustedText {
    value: String,
    untrusted: bool,
}

impl<const MAX: usize> Text<MAX> {
    pub fn new(value: impl AsRef<str>) -> ValidationResult<Self> {
        let value = value.as_ref();
        reject_secret_like(value)?;
        if value.len() > MAX {
            return Err(ValidationError::Size);
        }
        if value.contains('\u{001b}') {
            return Err(ValidationError::Format);
        }
        let value: String = value
            .chars()
            .filter(|character| display_character(*character))
            .collect();
        reject_secret_like(&value)?;
        Ok(Self(UntrustedText {
            value,
            untrusted: true,
        }))
    }

    pub fn from_terminal_input(value: impl AsRef<str>) -> ValidationResult<Self> {
        let value = value.as_ref();
        reject_secret_like(value)?;
        if value.len() > MAX {
            return Err(ValidationError::Size);
        }

        let mut characters = value.chars().peekable();
        let mut clean = String::with_capacity(value.len());
        while let Some(character) = characters.next() {
            match character {
                '\x1b' => match characters.peek() {
                    Some('[') => {
                        characters.next();
                        discard_csi(&mut characters);
                    }
                    Some(']' | 'P' | 'X' | '^' | '_') => {
                        characters.next();
                        discard_control_string(&mut characters);
                    }
                    Some(' '..='~') => {
                        while characters.next_if(|c| (' '..='/').contains(c)).is_some() {}
                        characters.next_if(|c| ('0'..='~').contains(c));
                    }
                    _ => (),
                },
                '\u{009b}' => discard_csi(&mut characters),
                '\u{0090}' | '\u{0098}' | '\u{009d}'..='\u{009f}' => {
                    discard_control_string(&mut characters);
                }
                safe if display_character(safe) => clean.push(safe),
                _ => (),
            }
        }
        Self::new(clean)
    }

    pub fn as_str(&self) -> &str {
        &self.0.value
    }
}

fn discard_csi(characters: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while characters.next_if(|c| (' '..='?').contains(c)).is_some() {}
    characters.next_if(|c| ('@'..='~').contains(c));
}

fn discard_control_string(characters: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(character) = characters.next_if(|c| *c != '\n') {
        if matches!(character, '\u{0007}' | '\u{009c}')
            || (character == '\x1b' && characters.next_if_eq(&'\\').is_some())
        {
            return;
        }
    }
}

impl<'de, const MAX: usize> Deserialize<'de> for Text<MAX> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let input = UntrustedText::deserialize(deserializer)?;
        let text = Self::new(&input.value).map_err(serde::de::Error::custom)?;
        if !input.untrusted || text.as_str() != input.value {
            return Err(serde::de::Error::custom(ValidationError::Format));
        }
        Ok(text)
    }
}

impl<const MAX: usize> JsonSchema for Text<MAX> {
    fn schema_name() -> Cow<'static, str> {
        format!("Text{MAX}").into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "required": ["value", "untrusted"],
            "additionalProperties": false,
            "properties": {
                "value": {"type": "string", "maxLength": MAX},
                "untrusted": {"const": true}
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Bounded<T, const MAX: usize>(Vec<T>);

impl<T, const MAX: usize> Bounded<T, MAX> {
    pub fn new(values: Vec<T>) -> ValidationResult<Self> {
        if values.len() > MAX {
            Err(ValidationError::Size)
        } else {
            Ok(Self(values))
        }
    }
}

impl<T, const MAX: usize> Deref for Bounded<T, MAX> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<'de, T: Deserialize<'de>, const MAX: usize> Deserialize<'de> for Bounded<T, MAX> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor<T, const MAX: usize>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>, const MAX: usize> serde::de::Visitor<'de> for Visitor<T, MAX> {
            type Value = Bounded<T, MAX>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "at most {MAX} entries")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(MAX));
                while values.len() < MAX {
                    match seq.next_element()? {
                        Some(value) => values.push(value),
                        None => return Ok(Bounded(values)),
                    }
                }
                if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(serde::de::Error::custom(ValidationError::Size));
                }
                Ok(Bounded(values))
            }
        }

        deserializer.deserialize_seq(Visitor::<T, MAX>(std::marker::PhantomData))
    }
}

impl<T: JsonSchema, const MAX: usize> JsonSchema for Bounded<T, MAX> {
    fn schema_name() -> Cow<'static, str> {
        format!("{}List{MAX}", T::schema_name()).into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "array",
            "maxItems": MAX,
            "items": generator.subschema_for::<T>()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hex<const N: usize>([u8; N]);

impl<const N: usize> Hex<N> {
    pub const fn new(bytes: [u8; N]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; N] {
        &self.0
    }
}

impl<const N: usize> std::str::FromStr for Hex<N> {
    type Err = ValidationError;

    fn from_str(value: &str) -> ValidationResult<Self> {
        if value.len() != N * 2 || value.bytes().any(|byte| byte.is_ascii_uppercase()) {
            return Err(ValidationError::Format);
        }
        let mut bytes = [0; N];
        hex::decode_to_slice(value, &mut bytes).map_err(|_| ValidationError::Format)?;
        Ok(Self(bytes))
    }
}

impl<const N: usize> fmt::Display for Hex<N> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&hex::encode(self.0))
    }
}

impl<const N: usize> Serialize for Hex<N> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de, const N: usize> Deserialize<'de> for Hex<N> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(serde::de::Error::custom)
    }
}

impl<const N: usize> JsonSchema for Hex<N> {
    fn schema_name() -> Cow<'static, str> {
        format!("Hex{N}").into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "minLength": N * 2,
            "maxLength": N * 2,
            "pattern": "^[0-9a-f]+$"
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ScopePath(String);

impl ScopePath {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ScopePath {
    type Error = ValidationError;

    fn try_from(value: String) -> ValidationResult<Self> {
        if value.len() > 256
            || value
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/_.-".contains(&byte))
        {
            return Err(ValidationError::Format);
        }
        reject_secret_like(&value)?;
        Ok(Self(value))
    }
}

impl From<ScopePath> for String {
    fn from(value: ScopePath) -> Self {
        value.0
    }
}

impl JsonSchema for ScopePath {
    fn schema_name() -> Cow<'static, str> {
        "ScopePath".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string", "minLength": 1, "maxLength": 256,
            "pattern": "^[a-zA-Z0-9_.-]+(?:/[a-zA-Z0-9_.-]+)*$"
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct Reading<const MAX: u32>(f64);

impl<const MAX: u32> TryFrom<f64> for Reading<MAX> {
    type Error = ValidationError;

    fn try_from(value: f64) -> ValidationResult<Self> {
        if (0.0..=f64::from(MAX)).contains(&value) {
            Ok(Self(value))
        } else {
            Err(ValidationError::Format)
        }
    }
}

impl<const MAX: u32> From<Reading<MAX>> for f64 {
    fn from(value: Reading<MAX>) -> Self {
        value.0
    }
}

impl<const MAX: u32> JsonSchema for Reading<MAX> {
    fn schema_name() -> Cow<'static, str> {
        format!("Reading{MAX}").into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "number", "minimum": 0, "maximum": MAX})
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MaskedLabel(String);

impl MaskedLabel {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn unknown() -> Self {
        Self("unknown".into())
    }
}

impl TryFrom<String> for MaskedLabel {
    type Error = ValidationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value == "unknown" {
            return Ok(Self(value));
        }
        let Some((local, domain)) = value.split_once('@') else {
            return Err(ValidationError::Format);
        };
        let Some((domain, suffix)) = domain.split_once('.') else {
            return Err(ValidationError::Format);
        };
        for label in [local, domain] {
            let bytes = label.as_bytes();
            if !matches!(bytes, [first, b'*', b'*', b'*'] if first.is_ascii_alphanumeric()) {
                return Err(ValidationError::Format);
            }
        }
        if !(2..=12).contains(&suffix.len())
            || !suffix.bytes().all(|byte| byte.is_ascii_alphabetic())
        {
            return Err(ValidationError::Format);
        }
        Ok(Self(value))
    }
}

impl From<MaskedLabel> for String {
    fn from(value: MaskedLabel) -> Self {
        value.0
    }
}
