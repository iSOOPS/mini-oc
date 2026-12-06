import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_riverpod/misc.dart' show Override;
import 'package:flutter_test/flutter_test.dart';
import 'package:mini_oc/pages/home_page.dart';
import 'package:mini_oc/stores.dart';
import 'package:mini_oc/src/rust/supervisor.dart' show ServiceMode, ServiceState;

ServiceState _st(ServiceMode mode) => ServiceState(
      mode: mode,
      servePid: null,
      ratholePid: null,
      port: 9464,
    );

class _FixedAuth extends AuthNotifier {
  _FixedAuth(this.initial);
  final AuthState initial;
  @override
  AuthState build() => initial;
}

void main() {
  testWidgets('「更新oc」按钮存在，点击弹确认框；取消不触发更新', (tester) async {
    var updateCalls = 0;
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          authProvider.overrideWith(() => _FixedAuth(const AuthState(
                userId: '100001',
                userName: 'samuel',
                boundDevice: 'macbook-pro',
              ))),
          serviceStateProvider.overrideWith((ref) => Stream.value(_st(ServiceMode.off))),
          updateOpencodeFnProvider
              .overrideWithValue(() async => updateCalls++ == 0 ? '' : ''),
        ],
        child: const MaterialApp(home: Scaffold(body: HomePage())),
      ),
    );
    await tester.pumpAndSettle();

    // 按钮存在
    expect(find.text('更新oc'), findsOneWidget);

    // 点击 → 弹确认框
    await tester.tap(find.text('更新oc'));
    await tester.pumpAndSettle();
    expect(find.text('确认更新'), findsOneWidget);

    // 取消 → 不触发更新
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(updateCalls, 0, reason: '取消确认不调用更新');
  });

  testWidgets('确认更新后调用 updateOpencode 并提示成功', (tester) async {
    var updateCalls = 0;
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          authProvider.overrideWith(() => _FixedAuth(const AuthState(
                userId: '100001',
                userName: 'samuel',
                boundDevice: 'macbook-pro',
              ))),
          serviceStateProvider.overrideWith((ref) => Stream.value(_st(ServiceMode.off))),
          updateOpencodeFnProvider.overrideWithValue(() async {
            updateCalls++;
            return 'opencode v9.9.9';
          }),
        ],
        child: const MaterialApp(home: Scaffold(body: HomePage())),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('更新oc'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('确认更新'));
    await tester.pumpAndSettle();

    expect(updateCalls, 1, reason: '确认后调用一次更新');
    expect(find.textContaining('opencode 更新完成'), findsOneWidget);
  });

  testWidgets('更新失败时提示错误', (tester) async {
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          authProvider.overrideWith(() => _FixedAuth(const AuthState(
                userId: '100001',
                userName: 'samuel',
                boundDevice: 'macbook-pro',
              ))),
          serviceStateProvider.overrideWith((ref) => Stream.value(_st(ServiceMode.off))),
          updateOpencodeFnProvider.overrideWithValue(
              () async => throw Exception('upgrade 失败')),
        ],
        child: const MaterialApp(home: Scaffold(body: HomePage())),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('更新oc'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('确认更新'));
    await tester.pumpAndSettle();

    expect(find.textContaining('更新失败'), findsOneWidget);
  });

  testWidgets('更新期间：启停按钮/开关灰禁且不显示转圈', (tester) async {
    // 用 Completer 挂起更新，观察更新进行中的 UI 状态。
    final release = Completer<void>();
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          authProvider.overrideWith(() => _FixedAuth(const AuthState(
                userId: '100001',
                userName: 'samuel',
                boundDevice: 'macbook-pro',
              ))),
          serviceStateProvider.overrideWith((ref) => Stream.value(_st(ServiceMode.off))),
          updateOpencodeFnProvider.overrideWithValue(() async {
            await release.future;
            return '';
          }),
        ],
        child: const MaterialApp(home: Scaffold(body: HomePage())),
      ),
    );
    await tester.pumpAndSettle();

    // 触发更新（弹框确认），更新挂起中
    await tester.tap(find.text('更新oc'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('确认更新'));
    await tester.pump();

    // 更新中：两个开关应灰禁（Switch.onChanged 为 null），且不显示转圈
    final tunnelSwitch = tester.widget<Switch>(find
        .descendant(
            of: find.widgetWithText(ListTile, '启动隧道'),
            matching: find.byType(Switch)));
    final localSwitch = tester.widget<Switch>(find
        .descendant(
            of: find.widgetWithText(ListTile, '启动本地服务'),
            matching: find.byType(Switch)));
    expect(tunnelSwitch.onChanged, isNull, reason: '更新期间隧道开关灰禁');
    expect(localSwitch.onChanged, isNull, reason: '更新期间本地开关灰禁');

    // 不应出现转圈（CircularProgressIndicator）
    expect(find.byType(CircularProgressIndicator), findsNothing,
        reason: '更新期间开关不转圈');

    // 「更新oc」「启动全部」按钮也应禁用
    final updateBtn =
        tester.widget<OutlinedButton>(find.ancestor(of: find.text('更新oc'), matching: find.byType(OutlinedButton)));
    expect(updateBtn.onPressed, isNull, reason: '更新期间「更新oc」按钮禁用');

    // 放行更新 → 恢复
    release.complete();
    await tester.pumpAndSettle();
    final tunnelSwitch2 = tester.widget<Switch>(find.descendant(
        of: find.widgetWithText(ListTile, '启动隧道'),
        matching: find.byType(Switch)));
    expect(tunnelSwitch2.onChanged, isNotNull, reason: '更新完成后隧道开关恢复');
  });
}
