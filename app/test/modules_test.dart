// Module on/off state: needs the PC to have the module and the parent to turn it on, and
// survives a restart. Pure Dart (no Rust calls), so it runs without the bridge.
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:hearth/hub.dart';
import 'package:hearth/modules.dart';

void main() {
  test('a module is on only when the PC has it and the parent turned it on', () {
    final dir = Directory.systemTemp.createTempSync('hearth-modules');
    addTearDown(() => dir.deleteSync(recursive: true));
    const m = HearthModule(
      id: 'learning',
      cap: 'learning.v1',
      title: 'Learning',
      description: '',
      package: 'hearth-learning',
    );
    final h = Hub('${dir.path}/pairing.bin', Uint8List(0));

    expect(h.moduleAvailable(m), isFalse);
    h.setModule(m, true);
    expect(h.moduleOn(m), isFalse, reason: 'PC lacks it');
    h.pcCaps = ['learning.v2'];
    expect(h.moduleOn(m), isFalse, reason: 'other version');
    h.pcCaps = ['learning.v1'];
    expect(h.moduleOn(m), isTrue);

    final again = Hub('${dir.path}/pairing.bin', Uint8List(0))..pcCaps = ['learning.v1'];
    expect(again.moduleOn(m), isTrue, reason: 'kept across restarts');
    again.setModule(m, false);
    expect(Hub('${dir.path}/pairing.bin', Uint8List(0)).enabledModules, isEmpty);
  });

  test('several PCs: names and module choices are kept per PC', () {
    final dir = Directory.systemTemp.createTempSync('hearth-pcs');
    addTearDown(() => dir.deleteSync(recursive: true));
    const m = HearthModule(id: 'learning', cap: 'learning.v1', title: '', description: '', package: '');
    final first = Hub('${dir.path}/pairing.bin', Uint8List(0));
    final third = Hub('${dir.path}/pairing-3.bin', Uint8List(0));
    expect(first.name, 'Family PC');
    expect(third.name, 'PC 3');
    third.rename("  Grandma's PC  ");
    expect(Hub('${dir.path}/pairing-3.bin', Uint8List(0)).name, "Grandma's PC");
    first.setModule(m, true);
    expect(File('${dir.path}/modules.json').existsSync(), isTrue, reason: 'the first PC keeps the old file');
    expect(Hub('${dir.path}/pairing-3.bin', Uint8List(0)).enabledModules, isEmpty, reason: 'its own choices');
    third.setModule(m, true);
    third.remember();
    expect(Hub.remembered([first, third]), third, reason: 'reopens on the PC shown last');
    expect(Hub.remembered([first]), first, reason: 'a removed PC falls back to the first');
    first.remember();
    third.forget();
    expect(dir.listSync().map((f) => f.path.split('/').last).toSet(), {
      'modules.json',
      'last-pc',
    }, reason: 'forget leaves the first PC alone');
  });
}
