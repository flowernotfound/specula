//! The one thread that calls CoreGraphics about PDF documents.

use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::sync::LazyLock;
use std::sync::mpsc::{self, Sender};
use std::thread;

use objc2::rc::autoreleasepool;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGPDFDocument;

pub(crate) type Documents = HashMap<u64, CFRetained<CGPDFDocument>>;

type Job = Box<dyn FnOnce(&mut Documents) + Send>;

static JOBS: LazyLock<Sender<Job>> = LazyLock::new(|| {
    let (jobs, received) = mpsc::channel::<Job>();
    thread::Builder::new()
        .name("pdf".to_owned())
        .spawn(move || {
            let mut documents = Documents::new();
            for job in received {
                let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                    autoreleasepool(|_| job(&mut documents));
                }));
            }
        })
        .expect("the PDF thread can be started");
    jobs
});

pub(crate) fn send_to_pdf_thread(job: impl FnOnce(&mut Documents) + Send + 'static) {
    JOBS.send(Box::new(job)).expect("the PDF thread is running");
}

pub(crate) fn on_pdf_thread<T: Send + 'static>(
    job: impl FnOnce(&mut Documents) -> T + Send + 'static,
) -> T {
    let (reply, replied) = mpsc::sync_channel(1);
    send_to_pdf_thread(move |documents| {
        let _ = reply.send(job(documents));
    });
    replied.recv().expect("the PDF thread answers")
}
