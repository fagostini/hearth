// The Today card about web filtering says what the rules really are (it used to show demo numbers).
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter/painting.dart';
import 'package:hearth/model.dart';
import 'package:hearth/screens.dart';
import 'package:hearth/src/rust/api.dart' as rust;

rust.Rules _r(String user, rust.WebRule? web) => rust.Rules(
  user: user,
  schoolMinutes: 60,
  weekendMinutes: 60,
  apps: const [],
  web: web,
  allowed: const [],
  appsOnly: false,
  games: const [],
  teen: false,
  teenFrom: '',
  webOff: null,
  days: const [],
  name: '',
);

void main() {
  test('web filtering summary', () {
    expect(webSummary([_r('mia', null)]), isNull, reason: 'no child filtered: no card');
    expect(
      webSummary([
        _r(
          'mia',
          const rust.WebRule(
            safesearch: true,
            block: ['tiktok.com', 'roblox.com'],
            categories: [],
            allowOnly: false,
            allow: [],
          ),
        ),
        _r(
          'leo',
          const rust.WebRule(safesearch: true, block: ['tiktok.com'], categories: [], allowOnly: false, allow: []),
        ),
      ]),
      'Web filtering on · SafeSearch · 2 blocked sites',
    );
    expect(
      webSummary([
        _r('mia', const rust.WebRule(safesearch: false, block: [], categories: [], allowOnly: false, allow: [])),
        _r('leo', null),
      ]),
      'Web filtering on for 1 of 2 children · no blocked sites',
    );
    Child kid(List<String> blocked, int n) => Child(
      name: 'Mia',
      color: const Color(0xFF000000),
      tint: const Color(0xFF000000),
      ink: const Color(0xFF000000),
      usedMin: 0,
      limitMin: 60,
      locked: false,
      note: '',
      pill: '',
      blocked: blocked,
      blockedN: n,
    );
    final rules = [
      _r(
        'mia',
        const rust.WebRule(
          safesearch: true,
          block: ['tiktok.com', 'roblox.com'],
          categories: [],
          allowOnly: false,
          allow: [],
        ),
      ),
    ];
    expect(
      webSummary(rules, [
        kid(['tiktok.com'], 1),
      ]),
      'Web filtering on · SafeSearch · Blocked today: tiktok.com',
      reason: 'what the filter stopped beats what the list holds',
    );
    expect(
      webSummary(rules, [
        kid(['tiktok.com', 'roblox.com'], 5),
      ]),
      'Web filtering on · SafeSearch · Blocked today: tiktok.com, roblox.com and more',
    );
    expect(webSummary(rules, [kid(const [], 0)]), 'Web filtering on · SafeSearch · 2 blocked sites');
  });

  test('AI chat line names services only, and only when used', () {
    Child k(String n, List<String> ai) => Child(
      name: n,
      color: const Color(0xFF000000),
      tint: const Color(0xFF000000),
      ink: const Color(0xFF000000),
      usedMin: 0,
      limitMin: 60,
      locked: false,
      note: '',
      pill: '',
      ai: ai,
    );
    expect(aiSummary([k('Mia', const [])]), isNull);
    expect(
      aiSummary([k('Mia', const ['chatgpt.com', 'claude.ai']), k('Leo', const [])]),
      'AI chat today: Mia used chatgpt.com, claude.ai',
    );
  });
}
