// Modules: optional feature sets (learning, school route, ...). All are compiled in; a module
// shows up only when the PC has it (its `cap` is in the PC's Hello) and the parent turned it
// on in Family PC → Modules. Off = no screens, no messages, no notifications.
import 'package:material_ui/material_ui.dart' show Widget;

import 'hub.dart';
import 'screens/learning.dart';
import 'screens/network.dart';
import 'screens/tutor.dart';

class HearthModule {
  const HearthModule({
    required this.id,
    required this.cap,
    required this.title,
    required this.description,
    required this.package,
    this.onMessage,
    this.screen,
  });

  /// The `id` of its `Body::Module` messages, e.g. "learning".
  final String id;

  /// What the PC's Hello lists when it has this module, e.g. "learning.v1".
  final String cap;
  final String title;

  /// Two lines for the Modules screen.
  final String description;

  /// The PC package that provides it, named when the PC doesn't have it.
  final String package;

  /// A message for this module from the PC (`v` = the module's own message version).
  final void Function(Hub hub, int v, Object? payload)? onMessage;

  /// Its own screen, opened from Family PC → Modules while it's on.
  final Widget Function()? screen;

  // ponytail: no other screen hooks yet (Today chip, child page, Rules section); add each
  // when a module needs it, so their shape comes from a real use.
}

/// Every module the app knows.
const List<HearthModule> modules = [
  HearthModule(
    id: 'learning',
    cap: 'learning.v1',
    title: 'Learning',
    description: 'Homework tasks with extra time as a reward, a reading log, and minutes in learning apps.',
    package: 'hearth-learning',
    onMessage: onLearning,
    screen: LearningScreen.new,
  ),
  HearthModule(
    id: 'network',
    cap: 'network.v1',
    title: 'Home network',
    description:
        'Web rules and a bedtime for the console, TV or school laptop, through the PC as the home network\'s DNS.',
    package: 'hearth-network',
    onMessage: onNetwork,
    screen: NetworkScreen.new,
  ),
  HearthModule(
    id: 'tutor',
    cap: 'tutor.v1',
    title: 'Tutor',
    description: 'A tutor on a local model, limited to topics you choose; it explains instead of answering. You can read every conversation.',
    package: 'hearth-tutor',
    onMessage: onTutor,
    screen: TutorScreen.new,
  ),
];
