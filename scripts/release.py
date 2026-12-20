#!/usr/bin/env python3
"""Выпуск версии: поднять номер в Cargo.toml и Cargo.lock.

    python3 scripts/release.py bump --part patch       # поднять patch
    python3 scripts/release.py bump --part minor       # поднять minor
    python3 scripts/release.py bump --part none        # оставить текущую версию
    python3 scripts/release.py bump --part patch --dry-run

`bump` меняет только `version` пакета `logpose` в `[package]` Cargo.toml и
соответствующую запись в Cargo.lock — версии зависимостей не трогает, чтобы
`cargo --locked` оставался честной проверкой.
"""

from __future__ import annotations

import argparse
import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parent.parent

MANIFEST = ROOT / 'Cargo.toml'
LOCKFILE = ROOT / 'Cargo.lock'
PACKAGE = 'logpose'

VERSION = re.compile(r'^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$')
PACKAGE_BLOCK = re.compile(r'(?ms)(^\[package\]\n)(.*?)(?=^\[|\Z)')
VERSION_LINE = re.compile(r'(?m)(^version = ")([^"]+)(")')


def read(path: pathlib.Path) -> str:
    return path.read_text(encoding='utf-8')


def write(path: pathlib.Path, text: str) -> None:
    with open(path, 'w', encoding='utf-8', newline='\n') as f:
        f.write(text)


def next_version(version: str, bump: str) -> str:
    match = VERSION.fullmatch(version)
    if not match:
        raise ValueError(f'нужна версия SemVer вида X.Y.Z, получено: {version}')
    major, minor, patch = map(int, match.groups())
    if bump == 'major':
        major, minor, patch = major + 1, 0, 0
    elif bump == 'minor':
        minor, patch = minor + 1, 0
    elif bump == 'patch':
        patch += 1
    elif bump == 'none':
        return f'{major}.{minor}.{patch}'
    else:
        raise ValueError(f'неизвестная часть версии: {bump}')
    return f'{major}.{minor}.{patch}'


def package_version(manifest_text: str) -> str:
    block = PACKAGE_BLOCK.search(manifest_text)
    if not block:
        raise SystemExit('не нашли секцию [package] в Cargo.toml')
    body = block.group(2)
    if not re.search(rf'(?m)^name = "{re.escape(PACKAGE)}"$', body):
        raise SystemExit(f'в [package] ожидается name = "{PACKAGE}"')
    ver = VERSION_LINE.search(body)
    if not ver:
        raise SystemExit('не нашли version в секции [package] Cargo.toml')
    return ver.group(2)


def update_manifest(manifest_text: str, new_version: str) -> str:
    block = PACKAGE_BLOCK.search(manifest_text)
    if not block:
        raise SystemExit('не нашли секцию [package] в Cargo.toml')
    new_body, count = VERSION_LINE.subn(rf'\g<1>{new_version}\g<3>', block.group(2), count=1)
    if count != 1:
        raise SystemExit('не смогли однозначно обновить version в Cargo.toml')
    return manifest_text[:block.start(2)] + new_body + manifest_text[block.end(2):]


def cmd_bump(args: argparse.Namespace) -> None:
    manifest_text = read(MANIFEST)
    old = package_version(manifest_text)
    new = next_version(old, args.part)

    if not args.dry_run and new != old:
        write(MANIFEST, update_manifest(manifest_text, new))

        lock = read(LOCKFILE)
        lock, count = re.subn(
            rf'(?m)(^name = "{re.escape(PACKAGE)}"\nversion = "){re.escape(old)}(")',
            rf'\g<1>{new}\g<2>',
            lock,
        )
        if count != 1:
            raise SystemExit(f'не смогли однозначно обновить {PACKAGE} в Cargo.lock')
        write(LOCKFILE, lock)
    print(f'v{old} -> v{new}')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)

    up = sub.add_parser('bump', help='повысить версию пакета')
    up.add_argument('--part', required=True, choices=('patch', 'minor', 'major', 'none'))
    up.add_argument('--dry-run', action='store_true')
    up.set_defaults(run=cmd_bump)

    args = parser.parse_args()
    args.run(args)


if __name__ == '__main__':
    main()
