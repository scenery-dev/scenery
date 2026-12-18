import SceneryKit
import SwiftUI

/// The small mark at the start of a list row: each mark its own shape (filled circle, hollow circle,
/// half-filled circle, triangle, cross in a circle, lock), in a muted colour, with a tooltip and a VoiceOver
/// label in words. `.none` keeps the space so names line up.
struct RowMarkView: View {
    let mark: RowMark
    let help: String
    var size: CGFloat = 16

    var body: some View {
        if mark == .none {
            Color.clear.frame(width: size, height: size).accessibilityHidden(true)
        } else {
            MarkShape(mark: mark)
                .frame(width: size, height: size)
                .contentShape(Rectangle())
                .help(help.isEmpty ? mark.help : help)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(mark.label)
                .accessibilityHint(help.isEmpty ? "" : help)
        }
    }
}

/// The drawing, on a 16-point grid scaled to the frame.
private struct MarkShape: View {
    let mark: RowMark

    var body: some View {
        GeometryReader { geo in
            let s = min(geo.size.width, geo.size.height) / 16
            let colour = Theme.MarkTokens.token(mark)?.color ?? .clear
            ZStack {
                switch mark {
                case .online:
                    Circle().fill(colour).frame(width: 10 * s, height: 10 * s)
                case .local:
                    Circle().strokeBorder(colour, lineWidth: 1.6 * s).frame(width: 10 * s, height: 10 * s)
                case .syncing:
                    ZStack {
                        Circle().strokeBorder(colour, lineWidth: 1.6 * s)
                        HalfDisc().fill(colour)
                    }
                    .frame(width: 10 * s, height: 10 * s)
                case .warning:
                    ZStack {
                        Triangle().fill(colour)
                            .overlay(Triangle().stroke(colour, style: StrokeStyle(lineWidth: 1.2 * s, lineJoin: .round)))
                        VStack(spacing: 1.2 * s) {
                            Capsule().fill(Theme.surface).frame(width: 1.5 * s, height: 3.8 * s)
                            Circle().fill(Theme.surface).frame(width: 1.7 * s, height: 1.7 * s)
                        }
                        .offset(y: 1.6 * s)
                    }
                    .frame(width: 13 * s, height: 11.4 * s)
                case .critical:
                    ZStack {
                        Circle().fill(colour)
                        Cross().stroke(Theme.surface, style: StrokeStyle(lineWidth: 1.5 * s, lineCap: .round))
                            .frame(width: 4.6 * s, height: 4.6 * s)
                    }
                    .frame(width: 12 * s, height: 12 * s)
                case .teamsFeature:
                    VStack(spacing: 0) {
                        Shackle().stroke(colour, lineWidth: 1.4 * s).frame(width: 4.4 * s, height: 3.2 * s)
                        RoundedRectangle(cornerRadius: 1.3 * s).fill(colour).frame(width: 8 * s, height: 6 * s)
                    }
                    .offset(y: 0.6 * s)
                case .none:
                    EmptyView()
                }
            }
            .frame(width: geo.size.width, height: geo.size.height)
        }
    }
}

private struct HalfDisc: Shape {
    func path(in rect: CGRect) -> Path {
        var p = Path()
        p.addArc(center: CGPoint(x: rect.midX, y: rect.midY), radius: rect.width / 2,
                 startAngle: .degrees(-90), endAngle: .degrees(90), clockwise: false)
        p.closeSubpath()
        return p
    }
}

private struct Triangle: Shape {
    func path(in rect: CGRect) -> Path {
        var p = Path()
        p.move(to: CGPoint(x: rect.midX, y: rect.minY))
        p.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY))
        p.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
        p.closeSubpath()
        return p
    }
}

private struct Cross: Shape {
    func path(in rect: CGRect) -> Path {
        var p = Path()
        p.move(to: CGPoint(x: rect.minX, y: rect.minY))
        p.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY))
        p.move(to: CGPoint(x: rect.maxX, y: rect.minY))
        p.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
        return p
    }
}

/// A lock's shackle: an arch open at the bottom.
private struct Shackle: Shape {
    func path(in rect: CGRect) -> Path {
        var p = Path()
        let r = rect.width / 2
        p.move(to: CGPoint(x: rect.minX, y: rect.maxY))
        p.addLine(to: CGPoint(x: rect.minX, y: rect.minY + r))
        p.addArc(center: CGPoint(x: rect.midX, y: rect.minY + r), radius: r,
                 startAngle: .degrees(180), endAngle: .degrees(0), clockwise: false)
        p.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY))
        return p
    }
}
