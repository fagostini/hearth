import 'dart:math' as math;

import 'dart:async';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_zxing/flutter_zxing.dart';

import '../hub.dart';
import '../main.dart';

// ---------- Pair ----------

class PairScreen extends StatefulWidget {
  const PairScreen({super.key, this.first = false, this.target});

  /// Shown as the app's first screen (no back button).
  final bool first;

  /// Pair this one (another PC) instead of the PC on screen.
  final Hub? target;
  @override
  State<PairScreen> createState() => _PairScreenState();
}

class _PairScreenState extends State<PairScreen> with SingleTickerProviderStateMixin {
  late final AnimationController scan = AnimationController(vsync: this, duration: const Duration(milliseconds: 2600));

  /// Camera only where the scanner plugin exists (Android, iOS); the desktop app
  /// shows the placeholder and pairs by typing the code.
  final bool camera = Platform.isAndroid || Platform.isIOS;
  late final ScannerController? scanner = camera
      ? ScannerController(
          formats: const {BarcodeFormat.qrCode},
          scanWindow: const ScanWindow.full(),
          // terminals usually draw the code light on dark: read inverted codes too
          options: const ReaderOptions.camera().copyWith(tryInvert: true),
        )
      : null;
  bool busy = false;
  String? error;
  String? tried;
  final name = TextEditingController(text: "Parent's phone");

  Future<void> _onDetect(BarcodeCapture capture) async {
    final code = capture.barcode.text;
    final h = widget.target ?? hub;
    if (code.isEmpty || code == tried || busy || h == null) return;
    tried = code; // the camera sees the same code every frame: try each once
    setState(() {
      busy = true;
      error = null;
    });
    try {
      await h.pair(code, name: name.text);
      if (mounted && Navigator.of(context).canPop()) Navigator.of(context).pop();
    } catch (e) {
      if (mounted) {
        setState(() => error = pairingError(code, e));
      }
      // Allow the same code again after a pause (the error may have been the network), without
      // retrying it every camera frame.
      Future.delayed(const Duration(seconds: 5), () => tried = null);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    MediaQuery.of(context).disableAnimations ? scan.stop() : scan.repeat(reverse: true);
  }

  @override
  void dispose() {
    scanner?.dispose();
    scan.dispose();
    name.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    const ember = Color(0xFFE8622C);
    return Scaffold(
      backgroundColor: C.night,
      resizeToAvoidBottomInset: false, // the code dialog brings its own room for the keyboard
      appBar: AppBar(backgroundColor: C.night, foregroundColor: Colors.white, automaticallyImplyLeading: !widget.first),
      body: SafeArea(
        // Fills the screen when it fits (the Spacer pushes the note down), scrolls when it
        // doesn't (large text, small phone), so "Type the code instead" stays reachable.
        child: LayoutBuilder(
          builder: (context, box) => SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(24, 0, 24, 24),
            child: ConstrainedBox(
              constraints: BoxConstraints(minHeight: math.max(0, box.maxHeight - 24)),
              child: IntrinsicHeight(
                child: Column(
                  children: [
                    Text(
                      'Pair with your family PC',
                      textAlign: TextAlign.center,
                      style: display(32, color: Colors.white, height: 1.1),
                    ),
                    const SizedBox(height: 10),
                    Text.rich(
                      TextSpan(
                        style: body(15, color: const Color(0xFFC9CCDD), height: 1.5),
                        children: [
                          const TextSpan(text: 'On the PC, open Hearth and choose '),
                          TextSpan(
                            text: 'Pair a phone',
                            style: body(15, weight: 600, color: Colors.white, height: 1.5),
                          ),
                          const TextSpan(text: '. Then point this camera at the code.'),
                        ],
                      ),
                      textAlign: TextAlign.center,
                    ),
                    const SizedBox(height: 18),
                    // Shown by `hearthd phones` on the PC, to tell several phones apart.
                    TextField(
                      controller: name,
                      maxLength: 40,
                      textCapitalization: TextCapitalization.words,
                      style: body(15, color: Colors.white),
                      cursorColor: Colors.white,
                      decoration: InputDecoration(
                        labelText: 'Name for this phone',
                        labelStyle: body(13, color: const Color(0xFFC9CCDD)),
                        counterText: '',
                        isDense: true,
                        enabledBorder: OutlineInputBorder(
                          borderRadius: BorderRadius.circular(14),
                          borderSide: const BorderSide(color: Color(0xFF3A3F62)),
                        ),
                        focusedBorder: OutlineInputBorder(
                          borderRadius: BorderRadius.circular(14),
                          borderSide: const BorderSide(color: Colors.white),
                        ),
                      ),
                    ),
                    const SizedBox(height: 18),
                    Semantics(
                      label: 'Camera view, waiting for a pairing code',
                      child: Container(
                        width: 260,
                        height: 260,
                        clipBehavior: Clip.antiAlias,
                        decoration: BoxDecoration(color: C.nightCard, borderRadius: BorderRadius.circular(28)),
                        child: Stack(
                          fit: StackFit.expand,
                          children: [
                            if (camera)
                              BarcodeScanner(
                                controller: scanner,
                                onDetect: _onDetect,
                                overlayBuilder: (_, _) => const SizedBox.shrink(), // our viewfinder is drawn below
                                errorBuilder: (_, e) => Padding(
                                  padding: const EdgeInsets.all(40),
                                  child: Center(
                                    child: Text(
                                      e is CameraPermissionException
                                          ? 'Camera access is off. Allow it in Android settings, or type the code.'
                                          : 'The camera isn\'t available. Type the code instead.',
                                      textAlign: TextAlign.center,
                                      style: body(14, color: Colors.white, height: 1.4),
                                    ),
                                  ),
                                ),
                              ),
                            AnimatedBuilder(
                              animation: scan,
                              builder: (_, _) =>
                                  CustomPaint(painter: _ViewfinderPainter(scan.value, ember, placeholder: !camera)),
                            ),
                          ],
                        ),
                      ),
                    ),
                    const SizedBox(height: 20),
                    Text(
                      busy ? 'Pairing… waiting for the PC' : (error ?? 'Each code works once, for 10 minutes.'),
                      textAlign: TextAlign.center,
                      style: body(13, color: error == null ? const Color(0xFFC9CCDD) : const Color(0xFFFFB59A)),
                    ),
                    const Spacer(),
                    Container(
                      padding: const EdgeInsets.all(16),
                      decoration: BoxDecoration(color: C.nightCard, borderRadius: BorderRadius.circular(20)),
                      child: Row(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          const Icon(Icons.lock_outline, color: C.mint, size: 22),
                          const SizedBox(width: 12),
                          Expanded(
                            child: Text(
                              'Your phone and the PC talk end to end encrypted. The relay in between only passes sealed messages on and can\'t read names, times or requests.',
                              style: body(13, color: const Color(0xFFDADCE8), height: 1.5),
                            ),
                          ),
                        ],
                      ),
                    ),
                    const SizedBox(height: 14),
                    OutlinedButton(
                      onPressed: () => _typeCode(context, name.text, widget.target ?? hub),
                      style: OutlinedButton.styleFrom(
                        minimumSize: const Size.fromHeight(52),
                        foregroundColor: Colors.white,
                        side: const BorderSide(color: Color(0xFF3A3F62)),
                        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(18)),
                        textStyle: body(15, weight: 600),
                      ),
                      child: const Text('Type the code instead'),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// What to tell the parent when pairing fails. Details go to the log, not the screen.
String pairingError(String code, Object e) {
  debugPrint('pairing failed: $e');
  final t = code.trim();
  if (!t.startsWith('{') || !t.contains('"secret"')) return 'That isn\'t a Hearth pairing code.';
  if (!t.endsWith('}')) return 'Part of the code is missing. Copy all of it, or show a new code on the PC.';
  if ('$e'.contains('no answer from the PC')) {
    return 'The PC didn\'t answer. Check it is on, show a new code and try again.';
  }
  if ('$e'.contains('daily message limit')) return 'The relay\'s daily message limit is used up. Try again tomorrow, or use your own relay.';
  if ('$e'.contains('relay')) return 'Can\'t reach the relay. Check the phone is online and try again.';
  return 'That code didn\'t work. Show a new code on the PC and try again.';
}

/// Paste the code shown on the PC (`sudo hearthd pair --text` prints it).
Future<void> _typeCode(BuildContext context, String phoneName, Hub? target) async {
  final field = TextEditingController();
  String? error;
  var busy = false;
  await showDialog<void>(
    context: context,
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, set) => AlertDialog(
        title: const Text('Type the code'),
        content: TextField(
          controller: field,
          autofocus: true,
          minLines: 3,
          maxLines: 6,
          decoration: InputDecoration(
            labelText: 'Pairing code from the PC',
            errorText: error,
            border: const OutlineInputBorder(),
          ),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.of(ctx).pop(), child: const Text('Cancel')),
          FilledButton(
            // One attempt at a time: a code works once, so a double tap would fail the second.
            onPressed: busy
                ? null
                : () async {
                    final h = target;
                    if (h == null) return Navigator.of(ctx).pop();
                    set(() => busy = true);
                    try {
                      await h.pair(field.text, name: phoneName);
                      if (ctx.mounted) Navigator.of(ctx).pop();
                      if (context.mounted && Navigator.of(context).canPop()) Navigator.of(context).pop();
                    } catch (e) {
                      if (ctx.mounted) set(() => error = pairingError(field.text, e));
                    } finally {
                      if (ctx.mounted) set(() => busy = false);
                    }
                  },
            child: const Text('Pair'),
          ),
        ],
      ),
    ),
  );
}

class _ViewfinderPainter extends CustomPainter {
  _ViewfinderPainter(this.t, this.color, {required this.placeholder});
  final double t;
  final Color color;
  final bool placeholder; // grey square where the camera picture would be

  @override
  void paint(Canvas canvas, Size s) {
    final p = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 4
      ..strokeCap = StrokeCap.round;
    const m = 24.0, l = 42.0, r = 14.0;
    for (final (x, y, dx, dy) in [
      (m, m, 1.0, 1.0),
      (s.width - m, m, -1.0, 1.0),
      (m, s.height - m, 1.0, -1.0),
      (s.width - m, s.height - m, -1.0, -1.0),
    ]) {
      final path = Path()
        ..moveTo(x, y + dy * l)
        ..lineTo(x, y + dy * r)
        ..quadraticBezierTo(x, y, x + dx * r, y)
        ..lineTo(x + dx * l, y);
      canvas.drawPath(path, p);
    }
    if (placeholder) {
      canvas.drawRRect(
        RRect.fromRectAndRadius(
          Rect.fromCenter(center: s.center(Offset.zero), width: 136, height: 136),
          const Radius.circular(10),
        ),
        Paint()..color = Colors.white.withValues(alpha: 0.14),
      );
    }
    final y = 32 + (s.height - 64) * t;
    canvas.drawLine(
      Offset(32, y),
      Offset(s.width - 32, y),
      Paint()
        ..color = color
        ..strokeWidth = 2
        ..maskFilter = const MaskFilter.blur(BlurStyle.normal, 1.5),
    );
  }

  @override
  bool shouldRepaint(_ViewfinderPainter o) => o.t != t;
}
