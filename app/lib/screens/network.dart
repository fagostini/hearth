import 'package:material_ui/material_ui.dart';

import '../hub.dart';
import '../main.dart';
import '../modules.dart';
import 'widgets.dart';

/// The network module's last state from the PC: {listen, devices}.
final networkState = ValueNotifier<Map<String, dynamic>?>(null);

void onNetwork(Hub hub, int v, Object? payload) {
  if (payload is Map && payload['state'] is Map) {
    networkState.value = Map<String, dynamic>.from(payload['state'] as Map);
  }
}

/// Bedtimes offered per device: when its internet stops.
const _bedtimes = ['', '20:00-07:00', '21:00-07:00', '22:00-07:00', '23:00-07:00'];

/// Family PC → Modules → Home network: devices the PC sees on the home network; give one to
/// a child (their web rules) and a bedtime (no internet then).
class NetworkScreen extends StatefulWidget {
  const NetworkScreen({super.key});

  @override
  State<NetworkScreen> createState() => _NetworkScreenState();
}

class _NetworkScreenState extends State<NetworkScreen> {
  HearthModule get _m => modules.firstWhere((m) => m.id == 'network');

  void _send(Object payload) =>
      hub?.sendModule(_m, 1, payload).catchError((Object e) => debugPrint('hearth: network: $e'));

  @override
  void initState() {
    super.initState();
    _send({'get': true});
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('Home network'), backgroundColor: C.ground),
    body: ValueListenableBuilder(valueListenable: networkState, builder: (_, s, _) => _body(s)),
  );

  Widget _body(Map<String, dynamic>? s) {
    if (s == null) {
      return Center(
        child: Text('Waiting for the PC…', style: body(14, color: C.muted)),
      );
    }
    final listen = '${s['listen'] ?? ''}';
    final devices = (s['devices'] as List? ?? const []).cast<Map>();
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        Panel(
          child: Text(
            listen.isEmpty
                ? 'The PC has no home-network address right now.'
                : 'In your router\'s settings, set the DNS server it hands out (DHCP) to $listen. '
                      'Devices then use the PC for names, and get the rules you set here. '
                      'A device set to its own DNS server, or one that uses IPv6 DNS, gets around it.',
            style: body(13),
          ),
        ),
        const SizedBox(height: 12),
        if (devices.isEmpty)
          Text('No devices seen yet. They show up once they use the PC for DNS.', style: body(13, color: C.muted)),
        for (final d in devices)
          ListTile(
            contentPadding: EdgeInsets.zero,
            leading: const Icon(Icons.devices_other_outlined),
            title: Text('${d['name']}'.isEmpty ? '${d['mac']}' : '${d['name']}'),
            subtitle: Text(
              [
                if ('${d['user']}'.isNotEmpty) Hub.display('${d['user']}'),
                if ('${d['off']}'.isNotEmpty) 'off ${d['off']}',
                if ('${d['ip']}'.isNotEmpty) '${d['ip']}',
                if ((d['seen'] as int? ?? 0) > 0) 'seen ${_ago(d['seen'] as int)}',
              ].join(' · '),
            ),
            trailing: const Icon(Icons.edit_outlined),
            onTap: () => _edit(d),
          ),
      ],
    );
  }

  static String _ago(int at) {
    final d = DateTime.now().difference(DateTime.fromMillisecondsSinceEpoch(at * 1000));
    return d.inMinutes < 2
        ? 'just now'
        : (d.inHours < 1 ? '${d.inMinutes} min ago' : (d.inDays < 1 ? '${d.inHours} h ago' : '${d.inDays} d ago'));
  }

  Future<void> _edit(Map d) async {
    final name = TextEditingController(text: '${d['name']}');
    var user = '${d['user']}', off = '${d['off']}';
    final users = {...?hub?.rules.keys, if (user.isNotEmpty) user}.toList()..sort();
    final save = await showDialog<bool>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, set) => AlertDialog(
          title: Text('${d['mac']}'),
          content: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                TextField(
                  controller: name,
                  maxLength: 40,
                  decoration: const InputDecoration(labelText: 'Name', hintText: 'Living room TV'),
                ),
                Text('Whose web rules', style: body(13, color: C.muted)),
                Wrap(
                  spacing: 6,
                  children: [
                    for (final u in ['', ...users])
                      ChoiceChip(
                        label: Text(u.isEmpty ? 'Nobody' : Hub.display(u)),
                        selected: user == u,
                        onSelected: (_) => set(() => user = u),
                      ),
                  ],
                ),
                const SizedBox(height: 8),
                Text('No internet', style: body(13, color: C.muted)),
                Wrap(
                  spacing: 6,
                  children: [
                    for (final b in _bedtimes)
                      ChoiceChip(
                        label: Text(b.isEmpty ? 'Never' : b.replaceAll('-', '–')),
                        selected: off == b,
                        onSelected: (_) => set(() => off = b),
                      ),
                  ],
                ),
              ],
            ),
          ),
          actions: [
            TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: const Text('Forget')),
            FilledButton(onPressed: () => Navigator.of(ctx).pop(true), child: const Text('Save')),
          ],
        ),
      ),
    );
    if (save == null) return;
    _send(
      save
          ? {
              'set': {'mac': d['mac'], 'name': name.text.trim(), 'user': user, 'off': off},
            }
          : {'forget': d['mac']},
    );
  }
}
