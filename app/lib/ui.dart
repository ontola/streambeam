import 'package:flutter/material.dart';

/// Shared UI building blocks used by both the Watch and Beam tabs, so the two
/// stay visually identical (a device is a device; a status is a status) with a
/// single implementation.

/// A titled section header with an optional trailing widget (a count, spinner…).
class SectionHeader extends StatelessWidget {
  const SectionHeader(this.title, {this.trailing, super.key});

  final String title;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: Row(
        children: [
          Text(title, style: theme.textTheme.titleMedium),
          if (trailing != null) ...[const Spacer(), trailing!],
        ],
      ),
    );
  }
}

/// One device in a list — a discovered host to watch, or a client connected to
/// this beam. Highlighted when [active], optionally tappable, with a [status]
/// chip and [actions] (connect/wake/forget buttons), or a free-form [trailing].
///
/// Responsive: on wide tiles everything sits in one row like a `ListTile`. On
/// narrow ones (phones) cramming icon, name, address, status and two buttons
/// into one row squeezed the address down to a 3-line wrap, so the tile
/// stacks instead: icon + name + address on top, status and actions below.
class DeviceTile extends StatelessWidget {
  const DeviceTile({
    required this.icon,
    required this.title,
    this.subtitle,
    this.active = false,
    this.status,
    this.actions = const [],
    this.trailing,
    this.onTap,
    super.key,
  });

  final IconData icon;
  final String title;
  final String? subtitle;
  final bool active;

  /// Usually a [StatusChip]. Left of [actions] when wide, bottom-left when narrow.
  final Widget? status;

  /// Icon/text buttons. Right-aligned in both layouts.
  final List<Widget> actions;

  /// Extra trailing content, placed after [status] and [actions].
  final Widget? trailing;
  final VoidCallback? onTap;

  /// Below this tile width the layout stacks into two rows.
  static const double narrowBreakpoint = 440;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final hasTrailing =
        status != null || actions.isNotEmpty || trailing != null;
    final leading = Icon(
      icon,
      color: active
          ? theme.colorScheme.primary
          : theme.colorScheme.onSurfaceVariant,
    );

    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: Material(
        color: active
            ? theme.colorScheme.primaryContainer.withValues(alpha: 0.45)
            : theme.colorScheme.surfaceContainerHighest,
        borderRadius: BorderRadius.circular(12),
        clipBehavior: Clip.antiAlias,
        child: LayoutBuilder(
          builder: (context, constraints) {
            final narrow =
                hasTrailing && constraints.maxWidth < narrowBreakpoint;
            if (!narrow) {
              return ListTile(
                enabled: onTap != null,
                leading: leading,
                title: Text(title),
                subtitle: subtitle != null ? Text(subtitle!) : null,
                trailing: hasTrailing
                    ? Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          ?status,
                          ...actions,
                          ?trailing,
                        ],
                      )
                    : null,
                onTap: onTap,
              );
            }
            // Stacked: the whole card stays one tap target; the ListTile only
            // lays out the text (and greys it out when not tappable, matching
            // the wide layout).
            return InkWell(
              onTap: onTap,
              child: Padding(
                padding: const EdgeInsets.only(bottom: 4),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    ListTile(
                      enabled: onTap != null,
                      leading: leading,
                      title: Text(title),
                      subtitle: subtitle != null
                          ? Text(
                              subtitle!,
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                            )
                          : null,
                    ),
                    Padding(
                      // Line the status up with the title text: ListTile's
                      // 16px padding + 24px icon + 16px gap.
                      padding: const EdgeInsets.only(left: 56, right: 8),
                      child: Row(
                        children: [
                          ?status,
                          const Spacer(),
                          ...actions,
                          ?trailing,
                        ],
                      ),
                    ),
                  ],
                ),
              ),
            );
          },
        ),
      ),
    );
  }
}

/// A small rounded status pill (e.g. "Online" / "Offline" / "Connected").
class StatusChip extends StatelessWidget {
  const StatusChip({required this.label, this.highlight = false, super.key});

  final String label;
  final bool highlight;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final bg = highlight
        ? theme.colorScheme.primaryContainer
        : theme.colorScheme.surfaceContainerHighest;
    final fg = highlight
        ? theme.colorScheme.onPrimaryContainer
        : theme.colorScheme.onSurfaceVariant;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(12),
      ),
      child: Text(
        label,
        style: theme.textTheme.labelSmall?.copyWith(color: fg),
      ),
    );
  }
}

/// An inline status / notice message with optional copy + dismiss actions.
class StatusNotice extends StatelessWidget {
  const StatusNotice({
    required this.message,
    this.isError = false,
    this.onCopy,
    this.onDismiss,
    super.key,
  });

  final String message;
  final bool isError;
  final VoidCallback? onCopy;
  final VoidCallback? onDismiss;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final fg = isError
        ? theme.colorScheme.onErrorContainer
        : theme.colorScheme.onSurfaceVariant;

    return Material(
      color: isError
          ? theme.colorScheme.errorContainer
          : theme.colorScheme.surfaceContainerHighest,
      borderRadius: BorderRadius.circular(8),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 12, 4, 12),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (isError) ...[
              Icon(Icons.error_outline, color: fg, size: 20),
              const SizedBox(width: 8),
            ],
            Expanded(
              child: SelectableText(
                message,
                style: theme.textTheme.bodyMedium?.copyWith(color: fg),
              ),
            ),
            if (onCopy != null)
              IconButton(
                onPressed: onCopy,
                tooltip: 'Copy',
                icon: Icon(Icons.copy, size: 20, color: fg),
                visualDensity: VisualDensity.compact,
              ),
            if (onDismiss != null)
              IconButton(
                onPressed: onDismiss,
                tooltip: 'Dismiss',
                icon: Icon(Icons.close, size: 20, color: fg),
                visualDensity: VisualDensity.compact,
              ),
          ],
        ),
      ),
    );
  }
}

/// Keeps page content readable on large windows: full width on phones,
/// centered at a comfortable single-column width on desktop-sized screens
/// (an unconstrained device list stretching across a 5K display is absurd).
class CenteredContent extends StatelessWidget {
  const CenteredContent({required this.child, super.key});

  /// Comfortable single-column width for the device-list / settings cards.
  static const maxWidth = 640.0;

  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Center(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: maxWidth),
        child: child,
      ),
    );
  }
}
