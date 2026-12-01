//! Original-page previews through the Windows PDF renderer.
use crate::model::{PART_LIMIT, Result};
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Storage::Streams::IRandomAccessStream,
    Win32::{
        System::{
            Com::{IStream, STREAM_SEEK_SET},
            WinRT::{
                BSOS_DEFAULT, CreateRandomAccessStreamOverStream, RO_INIT_MULTITHREADED,
                RoInitialize, RoUninitialize,
            },
        },
        UI::Shell::SHCreateMemStream,
    },
};

struct Apartment(std::marker::PhantomData<std::rc::Rc<()>>);

impl Drop for Apartment {
    fn drop(&mut self) {
        // This value is created only after successful initialization on this thread.
        unsafe { RoUninitialize() };
    }
}

fn stream(bytes: Option<&[u8]>) -> Result<(IStream, IRandomAccessStream)> {
    // SHCreateMemStream copies the input and the adapter holds a COM reference.
    unsafe {
        let memory = SHCreateMemStream(bytes).ok_or("could not allocate a PDF stream")?;
        let random = CreateRandomAccessStreamOverStream(&memory, BSOS_DEFAULT)?;
        Ok((memory, random))
    }
}

pub(crate) struct PdfPages {
    document: PdfDocument,
    _apartment: Apartment,
}

impl PdfPages {
    pub(crate) fn open(bytes: &[u8]) -> Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        let apartment = Apartment(std::marker::PhantomData);
        let (_, input) = stream(Some(bytes))?;
        let document = PdfDocument::LoadFromStreamAsync(&input)?.join()?;
        Ok(Self {
            document,
            _apartment: apartment,
        })
    }

    pub(crate) fn render(&self, page_number: usize) -> Result<([f64; 2], Vec<u8>)> {
        let index = page_number
            .checked_sub(1)
            .ok_or("invalid PDF page number")?;
        let page = self.document.GetPage(u32::try_from(index)?)?;
        let size = page.Size()?;
        if !size.Width.is_finite()
            || !size.Height.is_finite()
            || size.Width <= 0.
            || size.Height <= 0.
        {
            return Err("invalid PDF page dimensions".into());
        }
        let scale = (2600. / size.Width.max(size.Height)).min(2.5);
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth((size.Width * scale).round().max(1.) as u32)?;
        options.SetDestinationHeight((size.Height * scale).round().max(1.) as u32)?;
        let (memory, output) = stream(None)?;
        page.RenderWithOptionsToStreamAsync(&output, &options)?
            .join()?;
        let len = usize::try_from(output.Size()?)?;
        if len == 0 || len > PART_LIMIT {
            return Err("invalid PDF preview size".into());
        }
        let mut bytes = vec![0; len];
        let mut read = 0;
        // The allocated buffer has room for the stream's reported byte count.
        unsafe {
            memory.Seek(0, STREAM_SEEK_SET, None)?;
            memory
                .Read(bytes.as_mut_ptr().cast(), len as u32, Some(&mut read))
                .ok()?
        };
        if read as usize != len || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err("Windows returned an incomplete PDF page preview".into());
        }
        Ok((
            [f64::from(size.Width) * 0.75, f64::from(size.Height) * 0.75],
            bytes,
        ))
    }
}
