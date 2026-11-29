import SwiftUI

enum ABTheme {
    static let background = Color(red: 5 / 255, green: 5 / 255, blue: 5 / 255)
    static let surface = Color(red: 17 / 255, green: 17 / 255, blue: 17 / 255)
    static let surfaceDeep = Color(red: 10 / 255, green: 10 / 255, blue: 10 / 255)
    static let line = Color(red: 36 / 255, green: 36 / 255, blue: 36 / 255)
    static let lineSoft = Color(red: 28 / 255, green: 28 / 255, blue: 28 / 255)
    static let text = Color(red: 245 / 255, green: 245 / 255, blue: 245 / 255)
    static let muted = Color(red: 154 / 255, green: 154 / 255, blue: 154 / 255)
    static let faint = Color(red: 122 / 255, green: 122 / 255, blue: 122 / 255)

    static let corner: CGFloat = 20
    static let cornerSmall: CGFloat = 12
}

struct ABCard<Content: View>: View {
    var padding: CGFloat = 18
    @ViewBuilder var content: Content

    var body: some View {
        content
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(ABTheme.surface)
            .clipShape(RoundedRectangle(cornerRadius: ABTheme.corner, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: ABTheme.corner, style: .continuous)
                    .stroke(ABTheme.line, lineWidth: 1)
            )
    }
}

struct ABPrimaryButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 15, weight: .semibold))
            .foregroundStyle(ABTheme.background)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 14)
            .background(configuration.isPressed ? ABTheme.muted : ABTheme.text)
            .clipShape(RoundedRectangle(cornerRadius: ABTheme.cornerSmall, style: .continuous))
    }
}

struct ABSecondaryButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 15, weight: .medium))
            .foregroundStyle(ABTheme.text)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 14)
            .background(ABTheme.surfaceDeep)
            .clipShape(RoundedRectangle(cornerRadius: ABTheme.cornerSmall, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: ABTheme.cornerSmall, style: .continuous)
                    .stroke(ABTheme.line, lineWidth: 1)
            )
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}

struct ABKicker: View {
    let text: String

    var body: some View {
        Text(text.uppercased())
            .font(.system(size: 11, weight: .semibold))
            .tracking(1.4)
            .foregroundStyle(ABTheme.faint)
    }
}

struct ABMetric: View {
    let label: String
    let value: String

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label.uppercased())
                .font(.system(size: 10, weight: .semibold))
                .tracking(1.0)
                .foregroundStyle(ABTheme.faint)
            Text(value)
                .font(.system(size: 18, weight: .medium, design: .monospaced))
                .foregroundStyle(ABTheme.text)
                .lineLimit(1)
                .minimumScaleFactor(0.7)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct ABStatusDot: View {
    let live: Bool

    var body: some View {
        Circle()
            .fill(live ? ABTheme.text : ABTheme.faint)
            .frame(width: 7, height: 7)
            .overlay(Circle().stroke(ABTheme.line, lineWidth: live ? 0 : 1))
    }
}

struct ABDivider: View {
    var body: some View {
        Rectangle().fill(ABTheme.lineSoft).frame(height: 1)
    }
}
