//! Small, forward-only libxml2 adapter. Accept plain UTF-8 elements, comments
//! and whitespace only. Never load DTDs, expand custom entities or use recovery.
use super::Error;
use std::{
    collections::BTreeMap,
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
};

#[link(name = "xml2")]
unsafe extern "C" {
    fn xmlReaderForMemory(
        data: *const c_char,
        len: c_int,
        url: *const c_char,
        encoding: *const c_char,
        options: c_int,
    ) -> *mut c_void;
    fn xmlFreeTextReader(reader: *mut c_void);
    fn xmlTextReaderRead(reader: *mut c_void) -> c_int;
    fn xmlTextReaderNodeType(reader: *mut c_void) -> c_int;
    fn xmlTextReaderConstName(reader: *mut c_void) -> *const c_char;
    fn xmlTextReaderConstValue(reader: *mut c_void) -> *const c_char;
    fn xmlTextReaderIsEmptyElement(reader: *mut c_void) -> c_int;
    fn xmlTextReaderMoveToNextAttribute(reader: *mut c_void) -> c_int;
    fn xmlTextReaderMoveToElement(reader: *mut c_void) -> c_int;
}

struct Reader(*mut c_void);
impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: the non-null reader is owned here and released exactly once.
        unsafe { xmlFreeTextReader(self.0) }
    }
}

pub(super) enum Event {
    Start(String, BTreeMap<String, String>),
    End,
}

pub(super) fn read(
    input: &str,
    mut emit: impl FnMut(Event) -> Result<(), Error>,
) -> Result<(), Error> {
    use Error::ReadFailure as Bad;
    // Reject even an internal DTD before passing bytes to the XML parser.
    if input.contains("<!DOCTYPE") || input.contains('\0') {
        return Err(Bad);
    }
    let len = input.len().try_into().map_err(|_| Bad)?;
    const NONET: c_int = 1 << 11;
    const NOERROR: c_int = 1 << 5;
    const NOWARNING: c_int = 1 << 6;
    // SAFETY: input remains live for the reader's entire lifetime. All strings
    // returned by the reader are copied before advancing it or changing nodes.
    unsafe {
        let raw = xmlReaderForMemory(
            input.as_ptr().cast(),
            len,
            ptr::null(),
            c"UTF-8".as_ptr(),
            NONET | NOERROR | NOWARNING,
        );
        if raw.is_null() {
            return Err(Bad);
        }
        let _reader = Reader(raw);
        let copy = |p: *const c_char| {
            if p.is_null() {
                return Err(Bad);
            }
            Ok(CStr::from_ptr(p).to_str().map_err(|_| Bad)?.to_owned())
        };
        let mut count = 0;
        loop {
            match xmlTextReaderRead(raw) {
                0 => return Ok(()),
                1 => {}
                _ => return Err(Bad),
            }
            match xmlTextReaderNodeType(raw) {
                1 => {
                    count += 1;
                    if count > 65536 {
                        return Err(Bad);
                    }
                    let name = copy(xmlTextReaderConstName(raw))?;
                    let empty = xmlTextReaderIsEmptyElement(raw) == 1;
                    let mut attrs = BTreeMap::new();
                    loop {
                        match xmlTextReaderMoveToNextAttribute(raw) {
                            0 => break,
                            1 if attrs.len() < 5 => {
                                let key = copy(xmlTextReaderConstName(raw))?;
                                let val = copy(xmlTextReaderConstValue(raw))?;
                                if attrs.insert(key, val).is_some() {
                                    return Err(Bad);
                                }
                            }
                            _ => return Err(Bad),
                        }
                    }
                    if !attrs.is_empty() && xmlTextReaderMoveToElement(raw) != 1 {
                        return Err(Bad);
                    }
                    emit(Event::Start(name, attrs))?;
                    if empty {
                        emit(Event::End)?;
                    }
                }
                15 => emit(Event::End)?,
                8 | 13 | 14 => {} // comment, whitespace, significant whitespace
                _ => return Err(Bad),
            }
        }
    }
}
