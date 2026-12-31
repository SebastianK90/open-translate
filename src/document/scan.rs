//! A page that is only a picture. The PDF process hands out its pixels, the text recognition
//! reads them outside of it, and the words come back with their places.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

/// An A4 page at 200 dpi has 3.9 million.
pub const MAX_PIXELS: usize = 8_000_000;

/// The brightness of each pixel. It leaves the PDF process without any file format, so a
/// PDF cannot use one to reach the program that reads the text.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub grey: Vec<u8>,
}

impl Picture {
    pub fn to_bytes(&self) -> Vec<u8> {
        let size = [self.width.to_le_bytes(), self.height.to_le_bytes()];
        [size.as_flattened(), &self.grey].concat()
    }

    pub fn from_bytes(mut bytes: Vec<u8>) -> Result<Self> {
        ensure!(bytes.len() > 8, "Invalid image.");
        let grey = bytes.split_off(8);
        let side = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let (width, height) = (side(0), side(4));
        ensure!(
            grey.len() <= MAX_PIXELS && u64::from(width) * u64::from(height) == grey.len() as u64,
            "Invalid image."
        );
        Ok(Self {
            width,
            height,
            grey,
        })
    }
}

/// A word and its sides in pixels, from the top left corner of the picture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

pub type Lines = Vec<Vec<Word>>;
/// Reads the lines of a page.
pub type Reader<'a> = dyn FnMut(Picture) -> Result<Lines> + 'a;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_picture_has_as_many_pixels_as_it_says() {
        let picture = Picture {
            width: 3,
            height: 2,
            grey: vec![0, 50, 100, 150, 200, 250],
        };
        let mut bytes = picture.to_bytes();
        let read = Picture::from_bytes(bytes.clone()).unwrap();
        assert_eq!((read.width, read.height, read.grey), (3, 2, picture.grey));
        bytes.pop();
        assert!(Picture::from_bytes(bytes).is_err());
        assert!(Picture::from_bytes(vec![0; 8]).is_err());
        assert!(Picture::from_bytes(vec![255; 9]).is_err());
    }
}
