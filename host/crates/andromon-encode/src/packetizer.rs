//! Normalizes encoder output into the existing AVCC wire frame format.
use crate::EncodeError;
use andromon_proto::video::VideoFrame;

#[derive(Default)]
pub(crate) struct Packetizer {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    sequence: u32,
}
impl Packetizer {
    pub fn header(&mut self, data: &[u8]) -> Result<(), EncodeError> {
        if data.first() == Some(&1) && data.len() >= 7 {
            let mut cursor = 6;
            let sps_count = data[5] & 31;
            for _ in 0..sps_count {
                self.remember(read_length(data, &mut cursor, 2)?.to_vec());
            }
            let count = *data.get(cursor).ok_or(EncodeError::InvalidBitstream)?;
            cursor += 1;
            for _ in 0..count {
                self.remember(read_length(data, &mut cursor, 2)?.to_vec());
            }
        } else {
            for nal in split(data)? {
                self.remember(nal);
            }
        }
        Ok(())
    }
    fn remember(&mut self, nal: Vec<u8>) {
        match nal.first().map(|b| b & 31) {
            Some(7) => self.sps = Some(nal),
            Some(8) => self.pps = Some(nal),
            _ => {}
        }
    }
    pub fn frame(&mut self, data: &[u8], pts_ns: u64) -> Result<Option<VideoFrame>, EncodeError> {
        let mut units = Vec::new();
        let mut vcl = false;
        let mut idr = false;
        for nal in split(data)? {
            match nal[0] & 31 {
                7 | 8 => self.remember(nal),
                kind => {
                    vcl |= (1..=5).contains(&kind);
                    idr |= kind == 5;
                    units.push(nal);
                }
            }
        }
        if !vcl {
            return Ok(None);
        }
        if idr {
            let position = units
                .iter()
                .position(|nal| nal[0] & 31 == 5)
                .ok_or(EncodeError::InvalidBitstream)?;
            units.splice(
                position..position,
                [
                    self.sps.clone().ok_or(EncodeError::MissingParameterSets)?,
                    self.pps.clone().ok_or(EncodeError::MissingParameterSets)?,
                ],
            );
        }
        let frame = VideoFrame {
            pts_ns,
            sequence: self.sequence,
            keyframe: idr,
            nal_units: units,
        };
        frame.to_frame().map_err(EncodeError::Protocol)?;
        self.sequence = self.sequence.wrapping_add(1);
        Ok(Some(frame))
    }
}
fn read_length<'a>(
    data: &'a [u8],
    cursor: &mut usize,
    size: usize,
) -> Result<&'a [u8], EncodeError> {
    let mut length = 0usize;
    for &byte in data
        .get(*cursor..*cursor + size)
        .ok_or(EncodeError::InvalidBitstream)?
    {
        length = (length << 8) | usize::from(byte);
    }
    *cursor += size;
    let end = cursor
        .checked_add(length)
        .ok_or(EncodeError::InvalidBitstream)?;
    let nal = data
        .get(*cursor..end)
        .filter(|nal| !nal.is_empty())
        .ok_or(EncodeError::InvalidBitstream)?;
    *cursor = end;
    Ok(nal)
}
fn split(data: &[u8]) -> Result<Vec<Vec<u8>>, EncodeError> {
    let start = |at: usize| {
        if data.get(at..at + 4) == Some(&[0, 0, 0, 1]) {
            4
        } else if data.get(at..at + 3) == Some(&[0, 0, 1]) {
            3
        } else {
            0
        }
    };
    let mut units = Vec::new();
    if start(0) > 0 {
        let mut cursor = 0;
        while cursor < data.len() {
            let prefix = start(cursor);
            if prefix == 0 {
                return Err(EncodeError::InvalidBitstream);
            }
            let begin = cursor + prefix;
            cursor = begin;
            while cursor < data.len() && start(cursor) == 0 {
                cursor += 1;
            }
            if cursor > begin {
                units.push(data[begin..cursor].to_vec());
            }
        }
    } else {
        let mut cursor = 0;
        while cursor < data.len() {
            units.push(read_length(data, &mut cursor, 4)?.to_vec());
        }
    }
    if units.is_empty() {
        Err(EncodeError::InvalidBitstream)
    } else {
        Ok(units)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn annex_b_and_length_prefixes_produce_the_same_frame() {
        let mut annex = Packetizer::default();
        let mut avcc = Packetizer::default();
        let a = annex
            .frame(
                &[0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 3],
                42,
            )
            .unwrap()
            .unwrap();
        let b = avcc
            .frame(
                &[
                    0, 0, 0, 2, 0x67, 1, 0, 0, 0, 2, 0x68, 2, 0, 0, 0, 2, 0x65, 3,
                ],
                42,
            )
            .unwrap()
            .unwrap();
        assert_eq!(a.to_frame().unwrap(), b.to_frame().unwrap());
        assert!(Packetizer::default().frame(&[0, 0, 0, 10, 1], 0).is_err());
    }
}
