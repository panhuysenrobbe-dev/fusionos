//! ATLAS fixture manifest and embedded-file registry.
//!
//! The Data Sources screen in Commit 10 must call `manifest()` directly; this
//! module owns the canonical parsed descriptors. `include_str!` makes a missing
//! registered fixture a build error, while manifest validation also rejects a
//! listed path with no bytes, an unlisted embedded fixture, and duplicate paths.

use super::provenance::{Provenance, ProvenanceError, ProvenanceKind, Timestamp};
use alloc::string::String;
use alloc::vec::Vec;

pub const MANIFEST_SCHEMA_VERSION: &str = "atlas.fixtures.v1";
pub const MANIFEST_JSON: &str = include_str!("manifest.json");

#[derive(Clone, Debug, PartialEq)]
pub struct FixtureDescriptor {
    pub path: String,
    pub provenance: Provenance,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FixtureManifest {
    pub schema_version: String,
    pub fixtures: Vec<FixtureDescriptor>,
}

#[derive(Clone, Copy, Debug)]
pub struct FixtureFile {
    pub path: &'static str,
    pub contents: &'static str,
}

/// Every non-manifest fixture data file is registered here exactly once and
/// must have a corresponding manifest descriptor. The contract fixture contains
/// no map entities and does not anticipate any later ATLAS commit.
pub const FIXTURE_FILES: &[FixtureFile] = &[
    FixtureFile {
        path: "maps/fixtures/contract.json",
        contents: include_str!("contract.json"),
    },
    FixtureFile {
        path: "maps/fixtures/urban_15km.atlas",
        contents: include_str!("urban_15km.atlas"),
    },
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManifestError {
    UnexpectedEnd,
    UnexpectedToken,
    TrailingCharacters,
    InvalidEscape,
    InvalidNumber,
    UnknownField,
    DuplicateField,
    MissingField(&'static str),
    SchemaVersionMismatch,
    UnknownProvenanceKind,
    InvalidProvenance(ProvenanceError),
    EmptyManifest,
    EmptyPath,
    EmptyDescription,
    DuplicateFixturePath,
    MissingFixtureFile,
    UnlistedFixtureFile,
    NonFixtureDeclaration,
}

impl From<ProvenanceError> for ManifestError {
    fn from(error: ProvenanceError) -> Self {
        Self::InvalidProvenance(error)
    }
}

pub fn fixture_file(path: &str) -> Option<&'static FixtureFile> {
    FIXTURE_FILES.iter().find(|file| file.path == path)
}

/// Parse and cross-check the canonical embedded manifest. No parsed copy is
/// stored globally, so future Data Sources views always read this source.
pub fn manifest() -> Result<FixtureManifest, ManifestError> {
    let manifest = parse_manifest(MANIFEST_JSON)?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

pub fn validate_manifest(manifest: &FixtureManifest) -> Result<(), ManifestError> {
    if manifest.schema_version != MANIFEST_SCHEMA_VERSION {
        return Err(ManifestError::SchemaVersionMismatch);
    }
    if manifest.fixtures.is_empty() {
        return Err(ManifestError::EmptyManifest);
    }
    for (index, descriptor) in manifest.fixtures.iter().enumerate() {
        if descriptor.path.trim().is_empty() {
            return Err(ManifestError::EmptyPath);
        }
        if descriptor.description.trim().is_empty() {
            return Err(ManifestError::EmptyDescription);
        }
        if descriptor.provenance.kind != ProvenanceKind::Fixture {
            return Err(ManifestError::NonFixtureDeclaration);
        }
        descriptor.provenance.validate()?;
        if manifest.fixtures[..index]
            .iter()
            .any(|previous| previous.path == descriptor.path)
        {
            return Err(ManifestError::DuplicateFixturePath);
        }
        if fixture_file(&descriptor.path).is_none() {
            return Err(ManifestError::MissingFixtureFile);
        }
    }
    for file in FIXTURE_FILES {
        if !manifest
            .fixtures
            .iter()
            .any(|descriptor| descriptor.path == file.path)
        {
            return Err(ManifestError::UnlistedFixtureFile);
        }
    }
    Ok(())
}

/// Strict parser for the small manifest schema. It handles JSON whitespace,
/// strings and escapes, numbers, arrays, objects, and rejects trailing data.
/// Unknown fields are errors so a misspelled provenance field cannot disappear.
pub fn parse_manifest(json: &str) -> Result<FixtureManifest, ManifestError> {
    let mut parser = Parser::new(json);
    parser.expect(b'{')?;
    let mut schema_version = None;
    let mut fixtures = None;
    if !parser.consume(b'}') {
        loop {
            let key = parser.string()?;
            parser.expect(b':')?;
            match key.as_str() {
                "schema_version" => {
                    set_once(&mut schema_version, parser.string()?)?;
                }
                "fixtures" => {
                    if fixtures.is_some() {
                        return Err(ManifestError::DuplicateField);
                    }
                    fixtures = Some(parser.fixture_array()?);
                }
                _ => return Err(ManifestError::UnknownField),
            }
            if parser.consume(b'}') {
                break;
            }
            parser.expect(b',')?;
        }
    }
    parser.finish()?;
    Ok(FixtureManifest {
        schema_version: schema_version.ok_or(ManifestError::MissingField("schema_version"))?,
        fixtures: fixtures.ok_or(ManifestError::MissingField("fixtures"))?,
    })
}

fn set_once(slot: &mut Option<String>, value: String) -> Result<(), ManifestError> {
    if slot.is_some() {
        return Err(ManifestError::DuplicateField);
    }
    *slot = Some(value);
    Ok(())
}

struct Parser<'a> {
    input: &'a str,
    position: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, position: 0 }
    }

    fn bytes(&self) -> &'a [u8] {
        self.input.as_bytes()
    }

    fn skip_whitespace(&mut self) {
        while self
            .bytes()
            .get(self.position)
            .is_some_and(|byte| matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
        {
            self.position += 1;
        }
    }

    fn consume(&mut self, expected: u8) -> bool {
        self.skip_whitespace();
        if self.bytes().get(self.position) == Some(&expected) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: u8) -> Result<(), ManifestError> {
        self.skip_whitespace();
        match self.bytes().get(self.position) {
            None => Err(ManifestError::UnexpectedEnd),
            Some(&actual) if actual == expected => {
                self.position += 1;
                Ok(())
            }
            Some(_) => Err(ManifestError::UnexpectedToken),
        }
    }

    fn finish(&mut self) -> Result<(), ManifestError> {
        self.skip_whitespace();
        if self.position == self.bytes().len() {
            Ok(())
        } else {
            Err(ManifestError::TrailingCharacters)
        }
    }

    fn string(&mut self) -> Result<String, ManifestError> {
        self.expect(b'"')?;
        let mut output = String::new();
        let mut segment_start = self.position;
        loop {
            let &byte = self
                .bytes()
                .get(self.position)
                .ok_or(ManifestError::UnexpectedEnd)?;
            match byte {
                b'"' => {
                    output.push_str(&self.input[segment_start..self.position]);
                    self.position += 1;
                    return Ok(output);
                }
                b'\\' => {
                    output.push_str(&self.input[segment_start..self.position]);
                    self.position += 1;
                    let escape = *self
                        .bytes()
                        .get(self.position)
                        .ok_or(ManifestError::UnexpectedEnd)?;
                    self.position += 1;
                    match escape {
                        b'"' => output.push('"'),
                        b'\\' => output.push('\\'),
                        b'/' => output.push('/'),
                        b'b' => output.push('\u{8}'),
                        b'f' => output.push('\u{c}'),
                        b'n' => output.push('\n'),
                        b'r' => output.push('\r'),
                        b't' => output.push('\t'),
                        b'u' => {
                            let scalar = self.hex_quad()?;
                            let character =
                                char::from_u32(scalar).ok_or(ManifestError::InvalidEscape)?;
                            output.push(character);
                        }
                        _ => return Err(ManifestError::InvalidEscape),
                    }
                    segment_start = self.position;
                }
                0..=0x1f => return Err(ManifestError::UnexpectedToken),
                _ => self.position += 1,
            }
        }
    }

    fn hex_quad(&mut self) -> Result<u32, ManifestError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let &byte = self
                .bytes()
                .get(self.position)
                .ok_or(ManifestError::UnexpectedEnd)?;
            self.position += 1;
            let digit = match byte {
                b'0'..=b'9' => (byte - b'0') as u32,
                b'a'..=b'f' => (byte - b'a' + 10) as u32,
                b'A'..=b'F' => (byte - b'A' + 10) as u32,
                _ => return Err(ManifestError::InvalidEscape),
            };
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn number(&mut self) -> Result<&'a str, ManifestError> {
        self.skip_whitespace();
        let start = self.position;
        if self.bytes().get(self.position) == Some(&b'-') {
            self.position += 1;
        }
        match self.bytes().get(self.position) {
            Some(b'0') => self.position += 1,
            Some(b'1'..=b'9') => {
                self.position += 1;
                while self
                    .bytes()
                    .get(self.position)
                    .is_some_and(u8::is_ascii_digit)
                {
                    self.position += 1;
                }
            }
            None => return Err(ManifestError::UnexpectedEnd),
            _ => return Err(ManifestError::InvalidNumber),
        }
        if self.bytes().get(self.position) == Some(&b'.') {
            self.position += 1;
            let fraction_start = self.position;
            while self
                .bytes()
                .get(self.position)
                .is_some_and(u8::is_ascii_digit)
            {
                self.position += 1;
            }
            if self.position == fraction_start {
                return Err(ManifestError::InvalidNumber);
            }
        }
        if self
            .bytes()
            .get(self.position)
            .is_some_and(|byte| matches!(byte, b'e' | b'E'))
        {
            self.position += 1;
            if self
                .bytes()
                .get(self.position)
                .is_some_and(|byte| matches!(byte, b'+' | b'-'))
            {
                self.position += 1;
            }
            let exponent_start = self.position;
            while self
                .bytes()
                .get(self.position)
                .is_some_and(u8::is_ascii_digit)
            {
                self.position += 1;
            }
            if self.position == exponent_start {
                return Err(ManifestError::InvalidNumber);
            }
        }
        Ok(&self.input[start..self.position])
    }

    fn fixture_array(&mut self) -> Result<Vec<FixtureDescriptor>, ManifestError> {
        self.expect(b'[')?;
        let mut fixtures = Vec::new();
        if self.consume(b']') {
            return Ok(fixtures);
        }
        loop {
            fixtures.push(self.fixture()?);
            if self.consume(b']') {
                return Ok(fixtures);
            }
            self.expect(b',')?;
        }
    }

    fn fixture(&mut self) -> Result<FixtureDescriptor, ManifestError> {
        self.expect(b'{')?;
        let mut path = None;
        let mut provenance = None;
        let mut description = None;
        if !self.consume(b'}') {
            loop {
                let key = self.string()?;
                self.expect(b':')?;
                match key.as_str() {
                    "path" => set_once(&mut path, self.string()?)?,
                    "provenance" => {
                        if provenance.is_some() {
                            return Err(ManifestError::DuplicateField);
                        }
                        provenance = Some(self.provenance()?);
                    }
                    "description" => set_once(&mut description, self.string()?)?,
                    _ => return Err(ManifestError::UnknownField),
                }
                if self.consume(b'}') {
                    break;
                }
                self.expect(b',')?;
            }
        }
        Ok(FixtureDescriptor {
            path: path.ok_or(ManifestError::MissingField("path"))?,
            provenance: provenance.ok_or(ManifestError::MissingField("provenance"))?,
            description: description.ok_or(ManifestError::MissingField("description"))?,
        })
    }

    fn provenance(&mut self) -> Result<Provenance, ManifestError> {
        self.expect(b'{')?;
        let mut kind = None;
        let mut source = None;
        let mut updated_at = None;
        let mut confidence = None;
        if !self.consume(b'}') {
            loop {
                let key = self.string()?;
                self.expect(b':')?;
                match key.as_str() {
                    "kind" => {
                        if kind.is_some() {
                            return Err(ManifestError::DuplicateField);
                        }
                        let label = self.string()?;
                        kind = Some(
                            ProvenanceKind::from_label(&label)
                                .ok_or(ManifestError::UnknownProvenanceKind)?,
                        );
                    }
                    "source" => set_once(&mut source, self.string()?)?,
                    "updated_at" => {
                        if updated_at.is_some() {
                            return Err(ManifestError::DuplicateField);
                        }
                        let milliseconds = self
                            .number()?
                            .parse::<u64>()
                            .map_err(|_| ManifestError::InvalidNumber)?;
                        updated_at = Some(Timestamp::from_unix_ms(milliseconds));
                    }
                    "confidence" => {
                        if confidence.is_some() {
                            return Err(ManifestError::DuplicateField);
                        }
                        confidence = Some(
                            self.number()?
                                .parse::<f32>()
                                .map_err(|_| ManifestError::InvalidNumber)?,
                        );
                    }
                    _ => return Err(ManifestError::UnknownField),
                }
                if self.consume(b'}') {
                    break;
                }
                self.expect(b',')?;
            }
        }
        let provenance = Provenance {
            kind: kind.ok_or(ManifestError::MissingField("kind"))?,
            source: source.ok_or(ManifestError::MissingField("source"))?,
            updated_at: updated_at.ok_or(ManifestError::MissingField("updated_at"))?,
            confidence: confidence.ok_or(ManifestError::MissingField("confidence"))?,
        };
        provenance.validate()?;
        Ok(provenance)
    }
}
