#!/usr/bin/env python3
"""Synthetic generic-password store. Never execute incoming scripts or commands."""
import base64
import hashlib
import json
import os
from pathlib import Path
import sys
import time
import unicodedata

root = Path(sys.argv[0]).parent
args = sys.argv[1:]
mode = (root / 'mode').read_text() if (root / 'mode').exists() else ''


def target(service, account, action):
    if mode != 'claude':
        return root / 'item'
    # Derive both fixture names independently using 0.1.20's claude_dirs.go.
    def name(directory):
        path = unicodedata.normalize('NFC', str(directory)).encode()
        return b'Claude Code-credentials-' + hashlib.sha256(path).hexdigest()[:8].encode()

    seat = hashlib.sha256(b'me@example.invalid').hexdigest()[:16]
    home = name(root / 'home')
    staged = name(root / 'claude-accounts' / seat)
    if home == staged or service not in (home, staged) or account != b'synthetic':
        sys.exit(7)
    slot = 'home' if service == home else 'staged'
    path = root / ('item' if slot == 'home' else 'staged-item')
    with (root / 'routes').open('a') as output:
        print(slot, action, 'present' if path.exists() else 'absent', file=output)
    return path


def event(name):
    with (root / 'events').open('a') as output:
        print(name, file=output)


def store(item, value):
    item.write_bytes(value)
    if mode == 'warning':
        print('objc: harmless runtime diagnostic', file=sys.stderr)


def reject(value):
    if mode == 'echo':
        print('security: error', file=sys.stderr)
        for form in (value, json.dumps(value.decode()).encode(), value.hex().encode(),
                     value.hex().upper().encode(), base64.b64encode(value)):
            sys.stderr.buffer.write(form + b'\n')
        sys.exit(0)


def split_line(data):
    assert 1 <= len(data) <= 4095 and data.endswith(b'\n')
    words = [bytearray()]
    escaped = False
    for c in data[:-1]:
        assert c >= 32 and c != 127
        if escaped:
            words[-1].append(c)
            escaped = False
        elif c == 92:
            escaped = True
        elif c == 32:
            words.append(bytearray())
        else:
            words[-1].append(c)
    assert not escaped and all(words)
    return list(map(bytes, words))


def write_line():
    line = sys.stdin.buffer.read()
    words = split_line(line)
    (root / 'line').write_bytes(line)
    update = words[1] == b'-U'
    event('update' if update else 'create')
    assert words[0] == b'add-generic-password'
    fields = words[2 if update else 1:]
    assert fields[::2] == [b'-s', b'-a', b'-w']
    item = target(fields[1], fields[3], 'update' if update else 'create')
    (root / 'service').write_bytes(fields[1])
    (root / 'account').write_bytes(fields[3])
    if not update:
        if mode == 'localized':
            item.write_bytes(b'other')
            print('security: SecKeychainAddGenericPassword: 已有此项目', file=sys.stderr)
            return
        if mode == 'refuse-create':
            sys.exit(51)
        if mode == 'concurrent':
            item.write_bytes(b'other')
        if mode == 'concurrent-empty':
            item.write_bytes(b'{}')
        if item.exists():
            print('security: SecKeychainAddGenericPassword: already exists (-25299)', file=sys.stderr)
            return
    if mode == 'echo':
        sys.stderr.buffer.write(line)
    reject(fields[5])
    if mode == 'late-error':
        sys.stderr.write('objc: ' + 'x' * 18000 + '\nsecurity: failure\n')
        return
    store(item, fields[5])


def script():
    data = sys.stdin.buffer.read()
    event('script')
    encoded = data.split(b'const input = ', 1)[1].split(b';', 1)[0]
    fields = {k: base64.b64decode(v, validate=True) for k, v in json.loads(encoded).items()}
    assert set(fields) == {'service', 'account', 'secret'}
    assert Path(sys.argv[0]).name == 'runner'
    item = target(fields['service'], fields['account'], 'script')
    for key in ('service', 'account'):
        (root / key).write_bytes(fields[key])
    if mode == 'timeout':
        (root / 'pid').write_text(str(os.getpid()))
        time.sleep(30)
        return -1
    if mode == 'nostatus':
        return 'no status'
    if mode in ('denied', 'locked', 'other-status', 'nonzero-status'):
        return {'denied': -25293, 'locked': -25308, 'other-status': -44000, 'nonzero-status': -128}[mode]
    # Both calls separately fit a six-second limit, but together exceed it.
    if mode == 'shared-timeout':
        time.sleep(3.6)
    if not item.exists():
        return -25300
    if mode == 'second-timeout':
        time.sleep(30)
    if mode in ('refuse-second', 'delete-refused', 'changed', 'similar', 'create-fallback', 'concurrent-empty'):
        assert item.read_bytes() == b'{}'
        if mode == 'changed':
            item.write_bytes(b'other')
        if mode == 'similar':
            item.write_bytes(b'{} ')
        return 'unknown' if mode == 'create-fallback' else -25293
    store(item, fields['secret'])
    return 0


if args == ['-i']:
    write_line()
elif args == ['-l', 'JavaScript', '-']:
    status = script()
    print(status)
    if mode == 'nonzero-status':
        sys.exit(1)
elif args[0] == 'add-generic-password':
    event('argument')
    if args[1] == '-s':  # Previous Claude command layout.
        sys.exit(51)
    assert args[1:3] == ['-U', '-s'] and args[4] == '-a' and args[6] == '-w'
    if mode not in ('nostatus', 'create-fallback', 'missing-runner'):
        sys.exit(51)
    store(target(os.fsencode(args[3]), os.fsencode(args[5]), 'argument'), os.fsencode(args[7]))
elif args[0] == 'find-generic-password':
    password = args[-1] == '-w'
    item = target(os.fsencode(args[2]), os.fsencode(args[4]), 'find' if password else 'stat')
    event('find' if password else 'stat')
    if not item.exists():
        sys.exit(44)
    if password:
        sys.stdout.buffer.write(item.read_bytes() + b'\n')
    else:
        print('"mdat"<timedate>="20261015183257Z"')
elif args[0] == 'delete-generic-password':
    event('delete')
    item = target(os.fsencode(args[2]), os.fsencode(args[4]), 'delete')
    if mode == 'delete-refused':
        sys.exit(51)
    if not item.exists():
        sys.exit(44)
    item.unlink()
else:
    event('unexpected')
    sys.exit(2)
