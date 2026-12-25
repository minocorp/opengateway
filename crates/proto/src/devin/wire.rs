use crate::codec::DecodeError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata<'a> {
    pub ide_name: &'a str,
    pub ide_version: &'a str,
    pub extension_name: &'a str,
    pub extension_version: &'a str,
    pub api_key: &'a str,
    pub locale: &'a str,
    pub user_jwt: Option<&'a str>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GetUserJwtResponse {
    pub user_jwt: String,
    pub custom_api_server_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliModelConfig {
    pub uid: String,
    pub label: String,
    pub disabled: bool,
    pub supports_images: bool,
    pub supports_thinking: bool,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u32>,
    pub family: Option<ModelFamily>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelFamily {
    pub label: String,
    pub is_default: bool,
    pub entries: Vec<ModelFamilyEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelFamilyEntry {
    pub key: String,
    pub name: String,
    pub order: u64,
}

#[derive(Debug, Default)]
pub(super) struct Encoder {
    buf: Vec<u8>,
}

impl Encoder {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn finish(self) -> Vec<u8> {
        self.buf
    }

    fn varint(&mut self, mut value: u64) {
        while value > 0x7f {
            let byte = ((value & 0x7f) as u8) | 0x80;
            self.buf.push(byte);
            value >>= 7;
        }
        #[expect(clippy::cast_possible_truncation, reason = "value <= 0x7f fits in u8")]
        self.buf.push(value as u8);
    }

    fn tag(&mut self, field: u32, wire: u32) {
        self.varint(u64::from((field << 3) | wire));
    }

    pub(super) fn string(&mut self, field: u32, value: &str) {
        if value.is_empty() {
            return;
        }
        self.bytes(field, value.as_bytes());
    }

    pub(super) fn bytes(&mut self, field: u32, value: &[u8]) {
        self.tag(field, 2);
        self.varint(value.len() as u64);
        self.buf.extend_from_slice(value);
    }

    pub(super) fn uint32(&mut self, field: u32, value: u32) {
        if value == 0 {
            return;
        }
        self.tag(field, 0);
        self.varint(u64::from(value));
    }

    pub(super) fn uint64(&mut self, field: u32, value: u64) {
        if value == 0 {
            return;
        }
        self.tag(field, 0);
        self.varint(value);
    }

    pub(super) fn bool(&mut self, field: u32, value: bool) {
        if !value {
            return;
        }
        self.tag(field, 0);
        self.varint(1);
    }

    pub(super) fn double(&mut self, field: u32, value: f64) {
        if value == 0.0 {
            return;
        }
        self.tag(field, 1);
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn message(&mut self, field: u32, build: impl FnOnce(&mut Self)) {
        let mut sub = Self::new();
        build(&mut sub);
        let bytes = sub.finish();
        self.bytes(field, &bytes);
    }
}

#[derive(Debug)]
pub(super) struct Decoder<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub(super) fn done(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub(super) fn read_varint(&mut self) -> Result<u64, DecodeError> {
        let mut result: u64 = 0;
        let mut shift: u32 = 0;
        loop {
            let Some(&byte) = self.data.get(self.pos) else {
                return Err(DecodeError::Event("truncated protobuf varint".to_owned()));
            };
            self.pos += 1;
            if shift >= 64 {
                return Err(DecodeError::Event("protobuf varint overflow".to_owned()));
            }
            result |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
    }

    pub(super) fn read_tag(&mut self) -> Result<(u32, u32), DecodeError> {
        let raw = self.read_varint()?;
        let tag = u32::try_from(raw)
            .map_err(|_| DecodeError::Event("protobuf tag overflow".to_owned()))?;
        Ok((tag >> 3, tag & 0x07))
    }

    pub(super) fn read_bytes(&mut self) -> Result<&'a [u8], DecodeError> {
        let len = self.read_varint()?;
        let len = usize::try_from(len)
            .map_err(|_| DecodeError::Event("protobuf length overflow".to_owned()))?;
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| DecodeError::Event("protobuf length overflow".to_owned()))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| DecodeError::Event("truncated protobuf bytes".to_owned()))?;
        self.pos = end;
        Ok(slice)
    }

    pub(super) fn read_string(&mut self) -> Result<String, DecodeError> {
        let bytes = self.read_bytes()?;
        String::from_utf8(bytes.to_vec())
            .map_err(|error| DecodeError::Event(format!("invalid utf-8 in protobuf: {error}")))
    }

    pub(super) fn read_bool(&mut self) -> Result<bool, DecodeError> {
        Ok(self.read_varint()? != 0)
    }

    pub(super) fn skip(&mut self, wire: u32) -> Result<(), DecodeError> {
        match wire {
            0 => {
                self.read_varint()?;
                Ok(())
            }
            1 => self.advance(8),
            2 => {
                self.read_bytes()?;
                Ok(())
            }
            5 => self.advance(4),
            other => Err(DecodeError::Event(format!(
                "unknown protobuf wire type {other}"
            ))),
        }
    }

    fn advance(&mut self, count: usize) -> Result<(), DecodeError> {
        let end = self
            .pos
            .checked_add(count)
            .ok_or_else(|| DecodeError::Event("protobuf offset overflow".to_owned()))?;
        if end > self.data.len() {
            return Err(DecodeError::Event("truncated protobuf field".to_owned()));
        }
        self.pos = end;
        Ok(())
    }
}

pub(super) fn encode_metadata(encoder: &mut Encoder, metadata: &Metadata<'_>) {
    encoder.string(1, metadata.ide_name);
    encoder.string(7, metadata.ide_version);
    encoder.string(12, metadata.extension_name);
    encoder.string(2, metadata.extension_version);
    encoder.string(3, metadata.api_key);
    encoder.string(4, metadata.locale);
    if let Some(jwt) = metadata.user_jwt {
        encoder.string(21, jwt);
    }
}

pub fn encode_get_user_jwt_request(metadata: &Metadata<'_>) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.message(1, |sub| encode_metadata(sub, metadata));
    encoder.finish()
}

pub fn decode_get_user_jwt_response(data: &[u8]) -> Result<GetUserJwtResponse, DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut response = GetUserJwtResponse::default();
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (1, 2) => response.user_jwt = decoder.read_string()?,
            (2, 2) => {
                let url = decoder.read_string()?;
                let trimmed = url.trim();
                if !trimmed.is_empty() {
                    response.custom_api_server_url = Some(trimmed.trim_end_matches('/').to_owned());
                }
            }
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok(response)
}

pub fn encode_get_cli_model_configs_request(metadata: &Metadata<'_>) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.message(1, |sub| encode_metadata(sub, metadata));
    encoder.finish()
}

// Field numbers come from Devin CLI's GetCliModelConfigsResponse / ClientModelConfig proto.
// https://github.com/yetone/magpie/blob/v0.1.5897/internal/provider/devin_images.go
pub fn decode_get_cli_model_configs_response(
    data: &[u8],
) -> Result<Vec<CliModelConfig>, DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut configs = Vec::new();
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (1, 2) => {
                let bytes = decoder.read_bytes()?;
                let config = decode_cli_model_config(bytes)?;
                if !config.uid.is_empty() {
                    configs.push(config);
                }
            }
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok(configs)
}

fn decode_cli_model_config(data: &[u8]) -> Result<CliModelConfig, DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut config = CliModelConfig::default();
    let mut default_in_family = false;
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (1, 2) => config.label = decoder.read_string()?,
            (4, 0) => config.disabled = decoder.read_bool()?,
            (5, 0) => config.supports_images = decoder.read_bool()?,
            (18, 0) => {
                let tokens = decoder.read_varint()?;
                if tokens > 0 {
                    config.context_window = Some(tokens);
                }
            }
            (22, 2) => config.uid = decoder.read_string()?,
            (23, 2) => {
                let bytes = decoder.read_bytes()?;
                let info = decode_model_info(bytes)?;
                if config.context_window.is_none() {
                    config.context_window = info.context;
                }
                if config.max_output_tokens.is_none() {
                    config.max_output_tokens = info.max_output;
                }
                if let Some(images) = info.supports_images {
                    config.supports_images = images;
                }
                if info.supports_thinking {
                    config.supports_thinking = true;
                }
            }
            (30, 2) => {
                let bytes = decoder.read_bytes()?;
                let mut family = decode_model_family(bytes)?;
                if default_in_family {
                    family.is_default = true;
                }
                config.family = Some(family);
            }
            (31, 0) => {
                if decoder.read_bool()? {
                    default_in_family = true;
                    if let Some(family) = &mut config.family {
                        family.is_default = true;
                    }
                }
            }
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok(config)
}

#[derive(Default)]
struct ModelInfo {
    context: Option<u64>,
    max_output: Option<u32>,
    supports_images: Option<bool>,
    supports_thinking: bool,
}

fn decode_model_info(data: &[u8]) -> Result<ModelInfo, DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut info = ModelInfo::default();
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (5, 0) => {
                let value = decoder.read_varint()?;
                if value > 0 {
                    info.context = Some(value);
                }
            }
            (6, 2) => {
                let bytes = decoder.read_bytes()?;
                let (images, thinking) = decode_model_features(bytes)?;
                if images.is_some() {
                    info.supports_images = images;
                }
                if thinking {
                    info.supports_thinking = true;
                }
            }
            (13, 0) => {
                let value = decoder.read_varint()?;
                if value > 0 {
                    info.max_output = u32::try_from(value).ok();
                }
            }
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok(info)
}

fn decode_model_features(data: &[u8]) -> Result<(Option<bool>, bool), DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut supports_images = None;
    let mut supports_thinking = false;
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (11, 0) => supports_images = Some(decoder.read_bool()?),
            (15, 0) => supports_thinking = decoder.read_bool()?,
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok((supports_images, supports_thinking))
}

fn decode_model_family(data: &[u8]) -> Result<ModelFamily, DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut family = ModelFamily::default();
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (1, 2) => family.label = decoder.read_string()?,
            (2, 2) => {
                let bytes = decoder.read_bytes()?;
                let entry = decode_model_family_entry(bytes)?;
                if !entry.key.is_empty() {
                    family.entries.push(entry);
                }
            }
            (3, 0) => family.is_default = decoder.read_bool()?,
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok(family)
}

fn decode_model_family_entry(data: &[u8]) -> Result<ModelFamilyEntry, DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut entry = ModelFamilyEntry::default();
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (1, 2) => entry.key = decoder.read_string()?,
            (2, 2) => {
                let bytes = decoder.read_bytes()?;
                let mut val = Decoder::new(bytes);
                while !val.done() {
                    let (vfield, vwire) = val.read_tag()?;
                    match (vfield, vwire) {
                        (1, 0) => entry.order = val.read_varint()?,
                        (2, 2) => entry.name = val.read_string()?,
                        (_, vwire) => val.skip(vwire)?,
                    }
                }
            }
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok(entry)
}
