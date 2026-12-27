//! A sound format as Windows' audio engine passes it around: what the plugin offers instead when
//! it is asked for one it cannot take. Many microphones deliver 16 or 24-bit whole numbers; the
//! engine then converts, but only if the effect names a format of its own.

use windows::Win32::Foundation::S_FALSE;
use windows::Win32::Media::Audio::Apo::{IAudioMediaType, IAudioMediaType_Impl, AUDIOMEDIATYPE_EQUAL_FORMAT_DATA, AUDIOMEDIATYPE_EQUAL_FORMAT_TYPES, AUDIOMEDIATYPE_EQUAL_FORMAT_USER_DATA, UNCOMPRESSEDAUDIOFORMAT};
use windows::Win32::Media::Audio::{WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0};
use windows_core::{implement, Ref, Result, BOOL, GUID};

pub const FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00AA00389B71);
const EXTENSIBLE: u16 = 0xFFFE;

#[implement(IAudioMediaType)]
struct Media {
    plain: UNCOMPRESSEDAUDIOFORMAT,
    wave: WAVEFORMATEXTENSIBLE,
}

/// 32-bit float with this rate, these channels and their places.
pub fn float(rate: f32, channels: u32, places: u32) -> IAudioMediaType {
    let frame = channels as u16 * 4;
    Media {
        plain: UNCOMPRESSEDAUDIOFORMAT {
            guidFormatType: FLOAT,
            dwSamplesPerFrame: channels,
            dwBytesPerSampleContainer: 4,
            dwValidBitsPerSample: 32,
            fFramesPerSecond: rate,
            dwChannelMask: places,
        },
        wave: WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: EXTENSIBLE,
                nChannels: channels as u16,
                nSamplesPerSec: rate as u32,
                nAvgBytesPerSec: rate as u32 * frame as u32,
                nBlockAlign: frame,
                wBitsPerSample: 32,
                cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
            dwChannelMask: places,
            SubFormat: FLOAT,
        },
    }
    .into()
}

impl IAudioMediaType_Impl for Media_Impl {
    fn IsCompressedFormat(&self) -> Result<BOOL> {
        Ok(false.into())
    }

    fn IsEqual(&self, other: Ref<IAudioMediaType>) -> Result<u32> {
        let mut o = UNCOMPRESSEDAUDIOFORMAT::default();
        // SAFETY: `o` is valid for writing.
        unsafe { other.ok()?.GetUncompressedAudioFormat(&mut o)? };
        let p = &self.plain;
        let same = o.guidFormatType == p.guidFormatType
            && o.dwSamplesPerFrame == p.dwSamplesPerFrame
            && o.dwBytesPerSampleContainer == p.dwBytesPerSampleContainer
            && o.dwValidBitsPerSample == p.dwValidBitsPerSample
            && o.fFramesPerSecond == p.fFramesPerSecond
            && o.dwChannelMask == p.dwChannelMask;
        // "No" is a success code of its own here.
        if same { Ok(AUDIOMEDIATYPE_EQUAL_FORMAT_TYPES | AUDIOMEDIATYPE_EQUAL_FORMAT_DATA | AUDIOMEDIATYPE_EQUAL_FORMAT_USER_DATA) } else { Err(S_FALSE.into()) }
    }

    fn GetAudioFormat(&self) -> *mut WAVEFORMATEX {
        // Lives as long as this object, and is only read, as the interface says.
        (&raw const self.wave).cast::<WAVEFORMATEX>().cast_mut()
    }

    fn GetUncompressedAudioFormat(&self, out: *mut UNCOMPRESSEDAUDIOFORMAT) -> Result<()> {
        // SAFETY: the caller's place for the answer.
        unsafe { out.write(self.plain) };
        Ok(())
    }
}
