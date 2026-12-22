import 'package:flutter_test/flutter_test.dart';
import 'package:streambeam/beam_page.dart';
import 'package:streambeam/src/rust/api.dart';

HostPairRequest _request({
  required bool proofVerified,
  bool viaInternet = false,
}) => HostPairRequest(
  id: BigInt.one,
  clientName: "Joep's phone",
  clientAddr: '192.168.1.20:50000',
  proofVerified: proofVerified,
  fingerprint: 'ab12-cd34-ef56',
  viaInternet: viaInternet,
);

void main() {
  test('a request without QR proof is flagged as unverified', () {
    final text = pairingPromptText(_request(proofVerified: false));
    expect(text, contains('did NOT scan your QR code'));
    expect(text, contains('ab12-cd34-ef56'));
  });

  test('a QR-verified request says so and shows the key', () {
    final text = pairingPromptText(_request(proofVerified: true));
    expect(text, contains('scanned the QR code'));
    expect(text, isNot(contains('did NOT')));
    expect(text, contains('ab12-cd34-ef56'));
  });

  test('an internet request names the link, not a made-up address', () {
    final text = pairingPromptText(
      _request(proofVerified: true, viaInternet: true),
    );
    expect(text, contains('over the internet'));
    expect(text, contains('pairing link'));
    expect(text, isNot(contains('192.168.1.20')));
  });
}
