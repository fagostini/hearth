import 'package:flutter_test/flutter_test.dart';
import 'package:hearth/screens/widgets.dart';

void main() {
  test('appName', () {
    expect(appName('phone:YouTube'), 'YouTube (phone)');
    expect(appName('phone:Maps 2.0'), 'Maps 2.0 (phone)');
    expect(appName('org.mozilla.firefox'), 'Firefox');
    expect(appName('games'), 'All games');
  });
}
