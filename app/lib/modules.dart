// Modules: optional feature sets (learning, school route, ...). All are compiled in; a module
// shows up only when the PC has it (its `cap` is in the PC's Hello) and the parent turned it
// on in Family PC → Modules. Off = no screens, no messages, no notifications.
import 'hub.dart';

class HearthModule {
  const HearthModule({
    required this.id,
    required this.cap,
    required this.title,
    required this.description,
    required this.package,
    this.onMessage,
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

  // ponytail: no screen hooks yet (Today chip, child page, Rules section); add each when
  // the first module needs it, so their shape comes from a real use.
}

/// Every module the app knows. Empty until the first one ships; while it is, the Modules
/// entry stays hidden.
const List<HearthModule> modules = [];
