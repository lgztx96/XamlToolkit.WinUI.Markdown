use std::ffi::c_void;
use std::ptr;

type HResult = i32;

#[link(name = "ole32")]
unsafe extern "system" {
    fn CreateStreamOnHGlobal(
        hglobal: isize,
        delete_on_release: i32,
        stream: *mut *mut c_void,
    ) -> HResult;
}

pub struct Stream(*mut c_void);

impl Stream {
    pub fn new() -> Result<Self, String> {
        let mut pointer: *mut c_void = ptr::null_mut();
        let result = unsafe { CreateStreamOnHGlobal(0, 1, &mut pointer) };
        if result < 0 || pointer.is_null() {
            return Err(format!("CreateStreamOnHGlobal failed: 0x{result:08x}"));
        }
        Ok(Self(pointer))
    }

    pub fn write(&self, data: &[u8]) -> Result<(), String> {
        unsafe {
            let vtbl = *(self.0 as *mut *const usize);
            let write: unsafe extern "system" fn(*mut c_void, *const u8, u32, *mut u32) -> HResult =
                std::mem::transmute(*vtbl.add(4));
            let result = write(self.0, data.as_ptr(), data.len() as u32, ptr::null_mut());
            if result < 0 {
                return Err(format!("IStream::Write failed: 0x{result:08x}"));
            }
        }
        Ok(())
    }

    pub fn seek(&self, move_by: i64, origin: u32) -> Result<u64, String> {
        unsafe {
            let vtbl = *(self.0 as *mut *const usize);
            let seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> HResult =
                std::mem::transmute(*vtbl.add(5));
            let mut position = 0u64;
            let result = seek(self.0, move_by, origin, &mut position);
            if result < 0 {
                return Err(format!("IStream::Seek failed: 0x{result:08x}"));
            }
            Ok(position)
        }
    }

    pub fn size(&self) -> Result<u64, String> {
        let size = self.seek(0, 2)?;
        self.seek(0, 0)?;
        Ok(size)
    }

    pub fn read(&self, buffer: &mut [u8]) -> Result<usize, String> {
        unsafe {
            let vtbl = *(self.0 as *mut *const usize);
            let read: unsafe extern "system" fn(*mut c_void, *mut u8, u32, *mut u32) -> HResult =
                std::mem::transmute(*vtbl.add(3));
            let mut read_bytes = 0u32;
            let result = read(
                self.0,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut read_bytes,
            );
            if result < 0 {
                return Err(format!("IStream::Read failed: 0x{result:08x}"));
            }
            Ok(read_bytes as usize)
        }
    }

    pub fn as_raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let vtbl = *(self.0 as *mut *const usize);
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*vtbl.add(2));
                release(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}
