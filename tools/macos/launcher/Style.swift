import SwiftUI

/// A colour with its own step for light and dark mode.
private func adaptive(light: (Double, Double, Double), dark: (Double, Double, Double)) -> Color {
    Color(nsColor: NSColor(name: nil) { appearance in
        let c = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? dark : light
        return NSColor(srgbRed: c.0, green: c.1, blue: c.2, alpha: 1)
    })
}

let mint = adaptive(light: (0.04, 0.43, 0.33), dark: (0.38, 0.95, 0.77))
/// Text on a mint button.
let onMint = adaptive(light: (1, 1, 1), dark: (0.03, 0.08, 0.06))
let warning = adaptive(light: (0.62, 0.31, 0), dark: (1, 0.72, 0.42))
/// The dark tones of the panorama, the same in both modes.
let ink = Color(red: 0.046, green: 0.057, blue: 0.083)
let slate = Color(red: 0.085, green: 0.102, blue: 0.14)

struct Panel<Content: View>: View {
    var spacing: CGFloat = 14
    @ViewBuilder var content: () -> Content
    var body: some View {
        VStack(alignment: .leading, spacing: spacing, content: content)
            .padding(18).frame(maxWidth: .infinity, alignment: .leading).card()
    }
}

extension View {
    func card(selected: Bool = false) -> some View {
        background(selected ? AnyShapeStyle(mint.opacity(0.13)) : AnyShapeStyle(Color.primary.opacity(0.045)),
                   in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(selected ? AnyShapeStyle(mint) : AnyShapeStyle(.separator)))
    }

    /// Text that may use as many lines as it needs.
    func wraps() -> some View { fixedSize(horizontal: false, vertical: true) }
}

struct Primary: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.headline).foregroundStyle(onMint)
            .padding(.horizontal, 22).frame(height: 40)
            .background(mint.opacity(!enabled ? 0.4 : configuration.isPressed ? 0.7 : 1), in: Capsule())
    }
}

/// The scrolling body every page shares.
struct PageBody<Content: View>: View {
    @ViewBuilder var content: () -> Content
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16, content: content)
                .frame(maxWidth: 1100, alignment: .leading)
                .padding(24).frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// A page with a column beside it that explains or edits what is selected.
///
/// This is not SwiftUI's own `inspector`. In an app built with the macOS 15 SDK, as the releases are, macOS 27 draws a
/// ScrollView inside an inspector a toolbar's height below the place where it takes clicks, so its buttons and fields
/// seem dead. A plain column has no such offset. Its bar also keeps the ScrollView under it away from the toolbar.
struct SidePanel<Main: View, Side: View>: View {
    let title: String
    @Binding var shown: Bool
    var width: CGFloat = 300
    @ViewBuilder var main: () -> Main
    @ViewBuilder var side: () -> Side
    var body: some View {
        HStack(spacing: 0) {
            main().frame(maxWidth: .infinity, maxHeight: .infinity)
            if shown {
                Divider()
                VStack(spacing: 0) {
                    HStack {
                        Text(title).font(.headline).accessibilityAddTraits(.isHeader)
                        Spacer()
                        Button { shown = false } label: { Image(systemName: "xmark") }
                            .buttonStyle(.borderless).help("Hide").accessibilityLabel("Hide \(title)")
                    }.padding(.horizontal, 18).padding(.vertical, 10)
                    Divider()
                    side().frame(maxWidth: .infinity, maxHeight: .infinity)
                }.frame(width: width)
            }
        }
    }
}

/// Said where settings are changed while the game runs with the earlier ones.
struct RunningNote: View {
    @ObservedObject var s: Session
    var body: some View {
        if s.running && !s.settingUp {
            Label("The game is running. What you change here is used the next time you start it.", systemImage: "info.circle")
                .font(.callout).wraps().padding(.horizontal, 14).padding(.vertical, 9)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(mint.opacity(0.13), in: RoundedRectangle(cornerRadius: 10))
        }
    }
}

struct Heading: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View { Text(text).font(.title3.bold()).padding(.top, 6).accessibilityAddTraits(.isHeader) }
}

struct Tag: View {
    let text: String
    var color: Color = .secondary
    init(_ text: String, color: Color = .secondary) { self.text = text; self.color = color }
    var body: some View {
        Text(text).font(.caption.weight(.semibold)).foregroundStyle(color).lineLimit(1).fixedSize()
            .padding(.horizontal, 7).padding(.vertical, 3)
            .background(color.opacity(0.14), in: RoundedRectangle(cornerRadius: 6))
    }
}

/// One line of an explanation: what it is, and its value.
struct Fact: View {
    let name: String
    let value: String
    init(_ name: String, _ value: String) { self.name = name; self.value = value }
    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(name).foregroundStyle(.secondary).frame(width: 78, alignment: .leading)
            Text(value).textSelection(.enabled).wraps()
        }.font(.callout).accessibilityElement(children: .combine)
    }
}

// A layered mountain panorama drawn at the window's current size.
struct Skyline: View {
    private let sky = Color(red: 0.38, green: 0.95, blue: 0.77)
    var body: some View {
        Canvas { ctx, size in
            let w = size.width, h = size.height
            let sun = CGPoint(x: w * 0.78, y: h * 0.46)
            ctx.fill(Path(CGRect(origin: .zero, size: size)), with: .radialGradient(
                Gradient(colors: [sky, .teal, .indigo, slate]), center: sun, startRadius: 8, endRadius: w * 0.56))
            ctx.fill(Path(ellipseIn: CGRect(x: sun.x - 48, y: sun.y - 48, width: 96, height: 96)), with: .color(.white.opacity(0.88)))
            for layer in 0..<4 {
                var path = Path()
                path.move(to: CGPoint(x: 0, y: h))
                for i in 0...100 {
                    let x = Double(i) / 100
                    let phase = x * 17 + Double(layer) * 2
                    let wave = sin(phase) * 0.12 + cos(phase * 2.6) * 0.045 + sin(phase * 8) * 0.014
                    let y = 0.49 + Double(layer) * 0.13 + wave
                    path.addLine(to: CGPoint(x: x * w, y: h * y))
                }
                path.addLine(to: CGPoint(x: w, y: h))
                ctx.fill(path, with: .color(ink.opacity(0.3 + Double(layer) * 0.17)))
            }
        }.overlay(LinearGradient(colors: [slate, slate.opacity(0.88), .clear], startPoint: .leading, endPoint: .trailing))
            .accessibilityHidden(true)
    }
}
