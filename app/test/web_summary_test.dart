// The Today card about web filtering says what the rules really are (it used to show demo numbers).
import 'package:flutter_test/flutter_test.dart';
import 'package:hearth/screens.dart';
import 'package:hearth/src/rust/api.dart' as rust;

rust.Rules _r(String user, rust.WebRule? web) =>
    rust.Rules(user: user, schoolMinutes: 60, weekendMinutes: 60, apps: const [], web: web, allowed: const []);

void main() {
  test('web filtering summary', () {
    expect(webSummary([_r('mia', null)]), isNull, reason: 'no child filtered: no card');
    expect(
      webSummary([
        _r('mia', const rust.WebRule(safesearch: true, block: ['tiktok.com', 'roblox.com'])),
        _r('leo', const rust.WebRule(safesearch: true, block: ['tiktok.com'])),
      ]),
      'Web filtering on · SafeSearch · 2 blocked sites',
    );
    expect(
      webSummary([_r('mia', const rust.WebRule(safesearch: false, block: [])), _r('leo', null)]),
      'Web filtering on for 1 of 2 children · no blocked sites',
    );
  });
}
