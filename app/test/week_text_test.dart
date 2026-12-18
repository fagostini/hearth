import 'package:flutter_test/flutter_test.dart';
import 'package:hearth/screens/learning.dart';

void main() {
  test('weekText', () {
    expect(
      weekText({
        'minutes': 95,
        'reading': 40,
        'tasks': 3,
        'known': 14,
        'cards': 20,
        'stuck': ['7 × 8', 'rhythm'],
      }),
      '95 min learning (40 reading) · 3 tasks done · 14 of 20 words known · stuck on 7 × 8, rhythm',
    );
    expect(
      weekText({'minutes': 0, 'reading': 0, 'tasks': 1, 'known': 0, 'cards': 0, 'stuck': []}),
      '0 min learning · 1 task done',
    );
  });
}
