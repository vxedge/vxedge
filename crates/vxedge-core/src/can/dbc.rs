//! Reading a bus's DBC: from a message name to the frame the gateway routes.
//!
//! Only what routing needs is taken: id, frame format and length. Signals are not decoded.

use std::collections::BTreeMap;

use can_dbc::{AttributeDefinition, AttributeValue, AttributeValueType, MessageId};
use serde::{Deserialize, Serialize};

/// The DBC attribute that states a message's frame format.
const FRAME_FORMAT: &str = "VFrameFormat";
/// Bit 31 of a DBC message id marks an extended (29-bit) identifier.
const EXTENDED_FLAG: u32 = 1 << 31;
const EXTENDED_MAX: u32 = 0x1FFF_FFFF;
const STANDARD_MAX: u32 = 0x7FF;

/// How a frame is written on the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FrameFormat {
    Classic,
    Fd,
}

impl FrameFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            FrameFormat::Classic => "classic",
            FrameFormat::Fd => "fd",
        }
    }
}

/// One DBC message as a route carries it. An extended and a standard id with the same number are
/// different ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanMessage {
    pub name: String,
    pub id: u32,
    pub extended: bool,
    pub format: FrameFormat,
    /// Payload bytes.
    pub length: u8,
}

impl CanMessage {
    /// The message as `vxcangw` takes it: `<name>=<id>:<std|ext>:<classic|fd>:<length>`.
    pub fn route(&self) -> String {
        format!(
            "{}={:#x}:{}:{}:{}",
            self.name,
            self.id,
            if self.extended { "ext" } else { "std" },
            self.format.as_str(),
            self.length
        )
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DbcError {
    #[error("it is not a DBC file this build can read: {0}")]
    Parse(String),
    #[error("it has no message `{name}`{}", hint(.known))]
    UnknownMessage { name: String, known: Vec<String> },
    #[error("it declares message `{0}` more than once, so a route cannot tell which is meant")]
    AmbiguousMessage(String),
    #[error(
        "message `{name}` has id {raw:#x}, which is neither an 11-bit id nor a 29-bit id marked \
         with bit 31"
    )]
    BadId { name: String, raw: u64 },
    #[error(
        "message `{name}` has `VFrameFormat` `{value}`. Only StandardCAN, ExtendedCAN, \
         StandardCAN_FD and ExtendedCAN_FD can be routed"
    )]
    UnsupportedFormat { name: String, value: String },
    #[error(
        "message `{name}` is {length} bytes long, and {} can carry {}",
        match .format { FrameFormat::Classic => "a classic CAN frame", FrameFormat::Fd => "a CAN FD frame" },
        match .format { FrameFormat::Classic => "0 to 8", FrameFormat::Fd => "0 to 8, 12, 16, 20, 24, 32, 48 or 64" }
    )]
    BadLength {
        name: String,
        length: u64,
        format: FrameFormat,
    },
}

/// Up to eight of the names the file does have, since the usual cause is a typo.
fn hint(known: &[String]) -> String {
    if known.is_empty() {
        return String::new();
    }
    let more = if known.len() > 8 { ", …" } else { "" };
    let shown: Vec<String> = known.iter().take(8).map(|n| format!("`{n}`")).collect();
    format!(" (it has {}{more})", shown.join(", "))
}

/// Whether a CAN FD frame can have this many payload bytes.
pub fn is_fd_length(length: u64) -> bool {
    matches!(length, 0..=8 | 12 | 16 | 20 | 24 | 32 | 48 | 64)
}

/// A parsed DBC file.
#[derive(Debug, Clone)]
pub struct Dbc {
    file: can_dbc::Dbc,
    /// Every `BO_` line's id as written, by message name. `can-dbc` keeps only the low 16 bits of
    /// a standard id, so an id that does not fit would be read as another message's.
    raw_ids: BTreeMap<String, Vec<u64>>,
}

impl Dbc {
    /// Parse a DBC file's bytes: UTF-8, or Windows-1252 as DBC editors write it.
    pub fn parse(bytes: &[u8]) -> Result<Self, DbcError> {
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => std::borrow::Cow::Borrowed(text),
            Err(_) => can_dbc::decode_cp1252(bytes)
                .ok_or_else(|| DbcError::Parse("its text encoding is unknown".into()))?,
        };
        let text = text.trim_start_matches('\u{feff}');
        let file = can_dbc::Dbc::try_from(text)
            .map_err(|e| DbcError::Parse(single_line(&e.to_string())))?;
        let mut raw_ids: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for line in text.lines() {
            let Some(rest) = line.trim_start().strip_prefix("BO_ ") else {
                continue;
            };
            let mut words = rest.split([' ', '\t', ':']).filter(|w| !w.is_empty());
            if let (Some(Ok(id)), Some(name)) = (words.next().map(str::parse), words.next()) {
                raw_ids.entry(name.to_string()).or_default().push(id);
            }
        }
        Ok(Self { file, raw_ids })
    }

    /// The message a route names.
    pub fn message(&self, name: &str) -> Result<CanMessage, DbcError> {
        let mut found = self.file.messages.iter().filter(|m| m.name == name);
        let Some(message) = found.next() else {
            return Err(DbcError::UnknownMessage {
                name: name.to_string(),
                known: self.file.messages.iter().map(|m| m.name.clone()).collect(),
            });
        };
        if found.next().is_some() {
            return Err(DbcError::AmbiguousMessage(name.to_string()));
        }
        let raw = match self.raw_ids.get(name).map(Vec::as_slice) {
            Some([raw]) => *raw,
            _ => u64::from(message.id.raw()),
        };
        let (id, extended) = split_id(raw).ok_or_else(|| DbcError::BadId {
            name: name.to_string(),
            raw,
        })?;
        let format = match self.stated_format(name, message.id)? {
            Some(format) => format,
            None if message.size > 8 => FrameFormat::Fd,
            None => FrameFormat::Classic,
        };
        let fits = match format {
            FrameFormat::Classic => message.size <= 8,
            FrameFormat::Fd => is_fd_length(message.size),
        };
        match u8::try_from(message.size) {
            Ok(length) if fits => Ok(CanMessage {
                name: name.to_string(),
                id,
                extended,
                format,
                length,
            }),
            _ => Err(DbcError::BadLength {
                name: name.to_string(),
                length: message.size,
                format,
            }),
        }
    }

    /// What `VFrameFormat` says of a message: its own value, then the file's default. A message's
    /// value is an index into the attribute's enum and the default is one of its strings.
    fn stated_format(&self, name: &str, id: MessageId) -> Result<Option<FrameFormat>, DbcError> {
        let value = match self.file.resolved_message_attribute(id, FRAME_FORMAT) {
            None => return Ok(None),
            Some(AttributeValue::String(s)) => s.clone(),
            Some(AttributeValue::Uint(i)) => self.format_name(*i),
            Some(AttributeValue::Int(i)) => match u64::try_from(*i) {
                Ok(i) => self.format_name(i),
                Err(_) => i.to_string(),
            },
            Some(AttributeValue::Double(d)) => d.to_string(),
        };
        match value.as_str() {
            "StandardCAN" | "ExtendedCAN" => Ok(Some(FrameFormat::Classic)),
            "StandardCAN_FD" | "ExtendedCAN_FD" => Ok(Some(FrameFormat::Fd)),
            _ => Err(DbcError::UnsupportedFormat {
                name: name.to_string(),
                value,
            }),
        }
    }

    /// The enum's name for `index`, from the file's own definition of the attribute, or from the
    /// usual numbering when the file states none.
    fn format_name(&self, index: u64) -> String {
        let defined = self
            .file
            .attribute_definitions
            .iter()
            .find_map(|d| match d {
                AttributeDefinition::Message(name, AttributeValueType::Enum(values))
                    if name == FRAME_FORMAT =>
                {
                    Some(values)
                }
                _ => None,
            });
        let name = match defined {
            Some(values) => usize::try_from(index).ok().and_then(|i| values.get(i)),
            None => None,
        };
        match (defined, name, index) {
            (Some(_), Some(name), _) => name.clone(),
            (None, _, 0) => "StandardCAN".into(),
            (None, _, 1) => "ExtendedCAN".into(),
            (None, _, 14) => "StandardCAN_FD".into(),
            (None, _, 15) => "ExtendedCAN_FD".into(),
            _ => index.to_string(),
        }
    }
}

/// A DBC id as `(id, extended)`, or `None` for one no CAN frame can have.
fn split_id(raw: u64) -> Option<(u32, bool)> {
    let raw = u32::try_from(raw).ok()?;
    if raw & EXTENDED_FLAG != 0 {
        let id = raw & !EXTENDED_FLAG;
        (id <= EXTENDED_MAX).then_some((id, true))
    } else {
        (raw <= STANDARD_MAX).then_some((raw, false))
    }
}

/// A parser's multi-line report on one line, for an error that names the file around it.
fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENUM: &str = "BA_DEF_ BO_ \"VFrameFormat\" ENUM \"StandardCAN\",\"ExtendedCAN\",\
        \"reserved\",\"J1939PG\",\"reserved\",\"reserved\",\"reserved\",\"reserved\",\"reserved\",\
        \"reserved\",\"reserved\",\"reserved\",\"reserved\",\"reserved\",\"StandardCAN_FD\",\
        \"ExtendedCAN_FD\";\n";

    fn dbc(messages: &str, attributes: &str) -> Dbc {
        let text =
            format!("VERSION \"\"\n\nNS_ :\n\nBS_:\n\nBU_: ZONE ECU\n\n{messages}\n{attributes}");
        Dbc::parse(text.as_bytes()).unwrap()
    }

    #[test]
    fn length_decides_when_no_format_is_stated() {
        let d = dbc("BO_ 291 Short: 8 ZONE\n\nBO_ 292 Long: 64 ZONE\n", "");
        assert_eq!(
            d.message("Short").unwrap(),
            CanMessage {
                name: "Short".into(),
                id: 0x123,
                extended: false,
                format: FrameFormat::Classic,
                length: 8
            }
        );
        assert_eq!(d.message("Long").unwrap().format, FrameFormat::Fd);
    }

    #[test]
    fn a_messages_own_format_wins_over_the_files_default() {
        let d = dbc(
            "BO_ 1 Own: 8 ZONE\n\nBO_ 2 Default: 8 ZONE\n",
            &format!(
                "{ENUM}BA_DEF_DEF_ \"VFrameFormat\" \"StandardCAN_FD\";\n\
                 BA_ \"VFrameFormat\" BO_ 1 0;\n"
            ),
        );
        assert_eq!(d.message("Own").unwrap().format, FrameFormat::Classic);
        assert_eq!(d.message("Default").unwrap().format, FrameFormat::Fd);
    }

    #[test]
    fn a_reserved_format_is_refused() {
        let d = dbc(
            "BO_ 1 M: 8 ZONE\n",
            &format!("{ENUM}BA_ \"VFrameFormat\" BO_ 1 3;\n"),
        );
        assert_eq!(
            d.message("M").unwrap_err(),
            DbcError::UnsupportedFormat {
                name: "M".into(),
                value: "J1939PG".into()
            }
        );
    }

    #[test]
    fn a_length_its_format_cannot_carry_is_refused() {
        let classic = dbc(
            "BO_ 1 M: 16 ZONE\n",
            &format!("{ENUM}BA_DEF_DEF_ \"VFrameFormat\" \"StandardCAN\";\n"),
        );
        assert!(matches!(
            classic.message("M").unwrap_err(),
            DbcError::BadLength {
                format: FrameFormat::Classic,
                length: 16,
                ..
            }
        ));
        let odd = dbc("BO_ 1 M: 13 ZONE\n", "");
        let err = odd.message("M").unwrap_err();
        assert!(err.to_string().contains("13 bytes"), "{err}");
        assert!(dbc("BO_ 1 M: 300 ZONE\n", "").message("M").is_err());
    }

    /// 2147483939 is bit 31 plus 0x123: an extended id below 0x800 stays extended.
    #[test]
    fn extended_ids_keep_their_flag_and_impossible_ids_are_refused() {
        let d = dbc(
            "BO_ 2147483939 Ext: 8 ZONE\n\nBO_ 65827 Wide: 8 ZONE\n\nBO_ 2048 Eleven: 8 ZONE\n",
            "",
        );
        let ext = d.message("Ext").unwrap();
        assert_eq!((ext.id, ext.extended), (0x123, true));
        // 65827 is 0x10123: read as 16 bits it would be 0x123, another message.
        assert!(matches!(d.message("Wide"), Err(DbcError::BadId { .. })));
        assert!(matches!(d.message("Eleven"), Err(DbcError::BadId { .. })));
    }

    #[test]
    fn an_unknown_message_names_the_known_ones() {
        let err = dbc("BO_ 1 BrakeCommand: 8 ZONE\n", "")
            .message("BrakeComand")
            .unwrap_err();
        assert!(err.to_string().contains("`BrakeCommand`"), "{err}");
    }

    #[test]
    fn a_repeated_message_name_is_ambiguous() {
        let d = dbc("BO_ 1 M: 8 ZONE\n\nBO_ 2 M: 8 ZONE\n", "");
        assert_eq!(
            d.message("M").unwrap_err(),
            DbcError::AmbiguousMessage("M".into())
        );
    }

    #[test]
    fn windows_1252_text_is_read_and_other_files_are_refused() {
        let mut bytes =
            b"VERSION \"\"\n\nNS_ :\n\nBS_:\n\nBU_: ZONE\n\nBO_ 1 M: 8 ZONE\n\nCM_ BO_ 1 \""
                .to_vec();
        bytes.push(0xB0); // a degree sign in Windows-1252, and not UTF-8
        bytes.extend_from_slice(b"C\";\n");
        assert!(Dbc::parse(&bytes).unwrap().message("M").is_ok());
        let err = Dbc::parse(b"kind: vehicle\n").unwrap_err().to_string();
        assert!(!err.contains('\n'), "{err}");
    }
}
