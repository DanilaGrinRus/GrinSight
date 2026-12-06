#!/usr/bin/env python3
"""O80: settings paths, transition gates and checkpoint save feedback."""

from package01_ui import run


settings = 'package01_tests::settings_from_wallet_chat_and_history_offer_security_bridges_and_paths'
picker = 'live::checkpoint::tests::export_picker_rejects_an_existing_file_and_reports_cancellation'
report = 'live::checkpoint::tests::export_result_survives_closed_settings_and_discards_the_old_session_reply'
colour = 'package01_tests::checkpoint_notice_uses_status_colours_and_the_update_flag_is_green'

if __name__ == '__main__':
    raise SystemExit(run([
        ('ui/app.slint', settings, 'password and words fail from history',
         'if (root.page == 1 || root.page == 4 || root.page == 5) && root.sheet == 7: SecuritySheet',
         'if (root.page == 1 || root.page == 4) && root.sheet == 7: SecuritySheet'),
        ('ui/app.slint', settings, 'Tor bridges fail from chat and history',
         'if (root.page == 0 || root.page == 1 || root.page == 4 || root.page == 5) && root.sheet == 12: TorSheet',
         'if (root.page == 0 || root.page == 1) && root.sheet == 12: TorSheet'),
        ('ui/app.slint', settings, 'settings hide the two paths',
         'if root.files-path != "" || root.guard-path != "": WalletPaths',
         'if false: WalletPaths'),
        ('src/live/checkpoint.rs', report, 'cancelled save drops feedback',
         'Err(outcome) => {\n            finish_export(app, outcome);',
         'Err(outcome) => {\n            let _ = outcome;\n            app.set_checkpoint_file_action(0);'),
        ('src/live/checkpoint.rs', picker, 'existing export target is accepted',
         'Ok(_) => Err(ExportOutcome::ExistingFile),', 'Ok(_) => Ok(path),'),
        ('ui/app.slint', colour, 'checkpoint save feedback is muted',
         'color: root.checkpoint-export-success ? Theme.accent : Theme.warn;',
         'color: Theme.muted;'),
    ]))
