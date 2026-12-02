//! Quit from the app menu (File → Quit OdHive, Ctrl+Q): like the tray's
//! Quit, it asks whether to stop the running instances first. Nothing
//! running (or the service not answering yet): it just quits.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Manager as _, Runtime};

use crate::tray::Owner;
use crate::update;

/// What the user chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    StopAndQuit,
    LeaveRunning,
    Stay,
}

/// Whether the question is being asked (a second Ctrl+Q does nothing).
#[derive(Default)]
pub struct Asking(AtomicBool);

/// The question and its three buttons for `running` (not empty).
pub fn question(running: &[Owner]) -> (String, [String; 3]) {
    let (stop, leave) = if running.len() == 1 {
        (
            "Stop 1 instance and Quit".to_owned(),
            "Quit, Leave it Running",
        )
    } else {
        (
            format!("Stop {} instances and Quit", running.len()),
            "Quit, Leave them Running",
        )
    };
    let text = format!(
        "{}\n\nInstances left running keep running in the OdHive service; \
         open OdHive again to see them.",
        update::running_names(running)
    );
    (text, [stop, leave.to_owned(), "Cancel".to_owned()])
}

/// The choice for the dialog's `answer` (the label of the button pressed;
/// closing the dialog stays).
pub fn choice(answer: &rfd::MessageDialogResult, buttons: &[String; 3]) -> Choice {
    match answer {
        rfd::MessageDialogResult::Custom(label) if *label == buttons[0] => Choice::StopAndQuit,
        rfd::MessageDialogResult::Custom(label) if *label == buttons[1] => Choice::LeaveRunning,
        // GTK answers Yes / No for the first two custom buttons.
        rfd::MessageDialogResult::Yes => Choice::StopAndQuit,
        rfd::MessageDialogResult::No => Choice::LeaveRunning,
        _ => Choice::Stay,
    }
}

/// Asks (on a thread: the dialog and the stops wait), then quits or not.
pub fn ask<R: Runtime>(app: &AppHandle<R>) {
    let asking = app.try_state::<Asking>();
    if asking
        .as_ref()
        .is_some_and(|a| a.0.swap(true, Ordering::SeqCst))
    {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let running = update::running(&app);
        if running.is_empty() {
            app.exit(0);
            return;
        }
        crate::show_window(&app);
        let (text, buttons) = question(&running);
        let answer = update::titled(&app, "Quit OdHive", &text)
            .set_level(rfd::MessageLevel::Warning)
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                buttons[0].clone(),
                buttons[1].clone(),
                buttons[2].clone(),
            ))
            .show();
        match choice(&answer, &buttons) {
            Choice::LeaveRunning => app.exit(0),
            Choice::StopAndQuit => match update::stop(&app, running) {
                Ok(()) => app.exit(0),
                Err(e) => {
                    update::titled(&app, "Quit OdHive", &format!("OdHive stays open: {e:#}"))
                        .set_level(rfd::MessageLevel::Error)
                        .set_buttons(rfd::MessageButtons::Ok)
                        .show();
                }
            },
            Choice::Stay => {}
        }
        if let Some(asking) = app.try_state::<Asking>() {
            asking.0.store(false, Ordering::SeqCst);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(project: &str, id: &str) -> Owner {
        Owner {
            project: project.into(),
            id: id.into(),
        }
    }

    #[test]
    fn the_question_names_what_runs_and_matches_the_tray() {
        let (text, buttons) = question(&[owner("shop", "main")]);
        assert!(text.starts_with("1 instance running: shop/main."));
        assert_eq!(
            buttons,
            [
                "Stop 1 instance and Quit",
                "Quit, Leave it Running",
                "Cancel"
            ]
            .map(String::from)
        );
        let (text, buttons) = question(&[owner("shop", "main"), owner("crm", "dev")]);
        assert!(text.starts_with("2 instances running: shop/main, crm/dev."));
        assert!(text.contains("keep running in the OdHive service"));
        assert_eq!(buttons[0], "Stop 2 instances and Quit");
        assert_eq!(buttons[1], "Quit, Leave them Running");
    }

    #[test]
    fn only_a_chosen_button_quits() {
        use rfd::MessageDialogResult as A;
        let (_, buttons) = question(&[owner("shop", "main"), owner("crm", "dev")]);
        let label = |i: usize| A::Custom(buttons[i].clone());
        assert_eq!(choice(&label(0), &buttons), Choice::StopAndQuit);
        assert_eq!(choice(&label(1), &buttons), Choice::LeaveRunning);
        assert_eq!(choice(&label(2), &buttons), Choice::Stay);
        assert_eq!(choice(&A::Yes, &buttons), Choice::StopAndQuit);
        assert_eq!(choice(&A::No, &buttons), Choice::LeaveRunning);
        // Closed with Escape or the window's close button.
        assert_eq!(choice(&A::Cancel, &buttons), Choice::Stay);
        assert_eq!(choice(&A::Ok, &buttons), Choice::Stay);
        assert_eq!(choice(&A::Custom("other".into()), &buttons), Choice::Stay);
    }
}
