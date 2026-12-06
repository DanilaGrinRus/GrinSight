#!/usr/bin/env python3
"""O84 and O85: wallet update menu and collapsible dashboard cards."""

from package01_ui import run


details = 'card_tests::collapsed_details_keep_copy_qr_delivery_and_the_known_auto_switch'
problems = 'card_tests::collapsed_problems_keep_an_older_open_problem_and_its_restart_action'
header = 'package01_tests::package01_header_fits_on_three_pages_in_each_language'
links = 'release_news::tests::menu_opens_only_fixed_https_destinations_with_validated_tags'

if __name__ == '__main__':
    raise SystemExit(run([
        ('ui/flows.slint', details, 'collapsed requisites lose address actions',
         'if root.copyable && root.full != "": HorizontalLayout {',
         'if root.show-groups && root.copyable && root.full != "": HorizontalLayout {'),
        ('ui/app.slint', details, 'collapsed requisites do not copy the message key',
         'key-box.select-all(); key-box.copy(); key-box.clear-selection();',
         'if (!root.collapsed) { key-box.select-all(); key-box.copy(); key-box.clear-selection(); }'),
        ('src/sync.rs', problems, 'a closed problem replaces an open problem',
         'self.entries.iter().rev().find(|entry| entry.open).or_else(|| self.entries.last())',
         'self.entries.last()'),
        ('ui/app.slint', problems, 'restart disappears in the collapsed card',
         'if p.restart: HorizontalLayout', 'if p.restart && !root.collapsed: HorizontalLayout'),
        ('ui/app.slint', details, 'manual delivery choice is not saved',
         'clicked => { Settings.by-hand = true; Settings.save(); }',
         'clicked => { Settings.by-hand = true; }'),
        ('ui/app.slint', details, 'unknown auto-receive state is shown as a switch',
         'if root.auto-known: Toggle', 'Toggle'),
        ('ui/wallet-header.slint', header, 'update flag appears without a newer version',
         'if ReleaseNews.version != "": ReleaseFlag { }', 'ReleaseFlag { }'),
        ('ui/wallet-header.slint', header, 'version in the compact header disappears',
         'min-height: 24px;\n    VersionTag { text: root.version; }', 'min-height: 24px;'),
        ('src/release_news.rs', links, 'unvalidated tag is appended to the release URL',
         'version(latest).is_some_and(|v| v > current_version)', '!latest.is_empty()'),
    ]))
