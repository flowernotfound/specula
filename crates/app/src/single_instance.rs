use async_channel::Receiver;
use gpui::App;
use launch::args::Target;

use crate::opening::{open_empty_window_if_none, open_target};

pub fn receive_requests(requests: Receiver<Option<Target>>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Ok(target) = requests.recv().await {
            cx.update(|cx| {
                match target {
                    Some(target) => open_target(target, cx),
                    None => open_empty_window_if_none(cx),
                }
                cx.activate(true);
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use gpui::TestAppContext;
    use session::Command;

    use workspace::{Launch, Workspace};

    use super::*;

    // Summary: Opens a window for the folder passed in, and does not add another for the same
    // folder.
    #[gpui::test]
    fn received_folders_open_windows(cx: &mut TestAppContext) {
        // Arrange: Configure it to run with a shell that does nothing, and start receiving.
        let home = tempfile::tempdir().unwrap();
        let folder_dir = tempfile::tempdir().unwrap();
        let folder = folder_dir.path().canonicalize().unwrap();
        let (sender, receiver) = async_channel::unbounded();
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::test_support::install_defaults(cx);
            cx.set_global(Launch {
                command: Command::new("/bin/sh").arg("-c").arg("exec sleep 60"),
                home: Some(home.path().canonicalize().unwrap()),
                perf: None,
                reveal: |_| Ok(()),
                trash: |_| Ok(()),
            });
            receive_requests(receiver, cx);
        });

        // Act: Pass a folder.
        sender
            .send_blocking(Some(Target::Folder(folder.clone())))
            .unwrap();
        cx.run_until_parked();

        // Assert: One window for that folder opens.
        assert_eq!(open_folders(cx), vec![Some(folder.clone())]);

        // Act: Pass the same folder again.
        sender
            .send_blocking(Some(Target::Folder(folder.clone())))
            .unwrap();
        cx.run_until_parked();

        // Assert: The number of windows does not increase.
        assert_eq!(open_folders(cx), vec![Some(folder)]);
    }

    // Summary: When no window exists and no folder is passed, an empty window opens.
    #[gpui::test]
    fn received_no_folder_opens_empty_window_when_none_open(cx: &mut TestAppContext) {
        // Arrange: Configure it to run with a shell that does nothing, and start receiving.
        let home = tempfile::tempdir().unwrap();
        let (sender, receiver) = async_channel::unbounded();
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::test_support::install_defaults(cx);
            cx.set_global(Launch {
                command: Command::new("/bin/sh").arg("-c").arg("exec sleep 60"),
                home: Some(home.path().canonicalize().unwrap()),
                perf: None,
                reveal: |_| Ok(()),
                trash: |_| Ok(()),
            });
            receive_requests(receiver, cx);
        });

        // Act: Pass no folder.
        sender.send_blocking(None).unwrap();
        cx.run_until_parked();

        // Assert: One window without a folder opens.
        assert_eq!(open_folders(cx), vec![None]);

        // Act: Pass no folder again.
        sender.send_blocking(None).unwrap();
        cx.run_until_parked();

        // Assert: The number of windows does not increase.
        assert_eq!(open_folders(cx), vec![None]);
    }

    // Summary: A file passed in opens in the window of the folder that contains it.
    #[gpui::test]
    fn received_file_opens_in_window_containing_it(cx: &mut TestAppContext) {
        // Arrange: Configure it to run with a shell that does nothing, start receiving, and open a
        // window for the folder.
        let home = tempfile::tempdir().unwrap();
        let folder_dir = tempfile::tempdir().unwrap();
        let folder = folder_dir.path().canonicalize().unwrap();
        let path = folder.join("x.txt");
        fs::write(&path, "x\n").unwrap();
        let (sender, receiver) = async_channel::unbounded();
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::test_support::install_defaults(cx);
            cx.set_global(Launch {
                command: Command::new("/bin/sh").arg("-c").arg("exec sleep 60"),
                home: Some(home.path().canonicalize().unwrap()),
                perf: None,
                reveal: |_| Ok(()),
                trash: |_| Ok(()),
            });
            receive_requests(receiver, cx);
        });
        sender
            .send_blocking(Some(Target::Folder(folder.clone())))
            .unwrap();
        cx.run_until_parked();

        // Act: Pass a file under that folder.
        sender
            .send_blocking(Some(Target::File {
                path,
                position: None,
            }))
            .unwrap();
        cx.run_until_parked();

        // Assert: The number of windows does not increase, and a tab for the file opens in that
        // window.
        assert_eq!(open_folders(cx), vec![Some(folder)]);
        let titles = cx.update(|cx| {
            let handle = cx.windows()[0].downcast::<Workspace>().unwrap();
            handle.read(cx).unwrap().file_titles(cx)
        });
        assert_eq!(titles, ["x.txt"]);
    }

    fn open_folders(cx: &mut TestAppContext) -> Vec<Option<PathBuf>> {
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|window| window.downcast::<Workspace>())
                .map(|handle| handle.read(cx).unwrap().folder.clone())
                .collect()
        })
    }
}
