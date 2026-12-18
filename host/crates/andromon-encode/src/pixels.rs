use crate::EncodeError;
use openh264::formats::{BgraSliceU8, YUVBuffer, YUVSource};

pub(super) struct BgraConverter {
    width: usize,
    height: usize,
    packed: Vec<u8>,
}
impl BgraConverter {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            packed: Vec::new(),
        }
    }
    pub fn convert(
        &mut self,
        data: &[u8],
        stride: usize,
        yuv: &mut YUVBuffer,
    ) -> Result<(), EncodeError> {
        let row = self.width * 4;
        let length = stride
            .checked_mul(self.height)
            .ok_or(EncodeError::InvalidInput)?;
        if stride < row || data.len() < length {
            return Err(EncodeError::InvalidInput);
        }
        let pixels = if stride == row {
            &data[..length]
        } else {
            self.packed.clear();
            self.packed.reserve(row * self.height);
            for line in data[..length].chunks_exact(stride) {
                self.packed.extend_from_slice(&line[..row]);
            }
            &self.packed
        };
        yuv.read_bgra8(BgraSliceU8::new(pixels, (self.width, self.height)));
        Ok(())
    }
}

pub(super) fn write_nv12(yuv: &YUVBuffer, target: &mut [u8]) {
    let (luma, chroma) = target.split_at_mut(yuv.y().len());
    luma.copy_from_slice(yuv.y());
    for (pair, (&u, &v)) in chroma
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(yuv.u().iter().zip(yuv.v()))
    {
        pair.copy_from_slice(&[u, v]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn padded_bgra_matches_packed_and_nv12_interleaves_planes() {
        let packed = [20, 40, 200, 255].repeat(16);
        let mut padded = Vec::new();
        for row in packed.as_chunks::<16>().0 {
            padded.extend_from_slice(row);
            padded.extend_from_slice(&[255; 8]);
        }
        let expected = YUVBuffer::from_bgra8_source(BgraSliceU8::new(&packed, (4, 4)));
        let mut yuv = YUVBuffer::new(4, 4);
        let mut converter = BgraConverter::new(4, 4);
        for (data, stride) in [(&padded[..], 24), (&packed[..], 16), (&padded[..], 24)] {
            converter.convert(data, stride, &mut yuv).unwrap();
            assert_eq!(yuv.y(), expected.y());
            assert_eq!(yuv.u(), expected.u());
            assert_eq!(yuv.v(), expected.v());
            let mut nv12 = vec![0; 24];
            write_nv12(&yuv, &mut nv12);
            assert_eq!(&nv12[..16], expected.y());
            for (index, pair) in nv12[16..].as_chunks::<2>().0.iter().enumerate() {
                assert_eq!(pair, &[expected.u()[index], expected.v()[index]]);
            }
        }
        assert!(converter.convert(&packed, 15, &mut yuv).is_err());
        assert!(converter.convert(&packed[..63], 16, &mut yuv).is_err());
    }
}
