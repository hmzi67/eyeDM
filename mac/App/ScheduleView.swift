import SwiftUI

/// When the downloads that wait for it start and stop.
struct ScheduleView: View {
    @State var schedule: Core.Schedule
    @State var atOnce: Int
    let runs: Bool
    @Environment(\.dismiss) private var dismiss

    private var problem: String? {
        guard schedule.enabled else { return nil }
        if schedule.start == nil, schedule.stop == nil { return "Choose a start time, a stop time or both." }
        if schedule.start == schedule.stop { return "The start and stop times must differ." }
        if schedule.once == nil, schedule.days == 0 { return "Choose at least one day." }
        return nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Form {
                Section {
                    Toggle("Download on a schedule", isOn: $schedule.enabled)
                } footer: {
                    Text("For downloads that you add to the schedule. EyeDM must be open and the Mac awake at that time.")
                        .footnote()
                }
                Section {
                    time("Start", $schedule.start, else: 23 * 60)
                    time("Stop", $schedule.stop, else: 7 * 60)
                    Picker("Repeat", selection: $schedule.once.isNone) {
                        Text("On these days").tag(true)
                        Text("Once").tag(false)
                    }
                    if schedule.once == nil {
                        HStack {
                            ForEach(0..<7, id: \.self) { d in
                                Toggle(Calendar.current.shortWeekdaySymbols[(d + 1) % 7], isOn: $schedule.days[day: d])
                                    .toggleStyle(.button)
                            }
                        }
                    } else {
                        DatePicker("Date", selection: $schedule.once.date, in: Date.now..., displayedComponents: .date)
                    }
                    Stepper("Of several, \(atOnce) at once", value: $atOnce, in: 1...16)
                }
                .disabled(!schedule.enabled)
            }
            .formStyle(.grouped)
            .scrollContentBackground(.hidden)
            .scrollDisabled(true)
            .fixedSize(horizontal: false, vertical: true)
            if let problem { Text(problem).foregroundStyle(.red).padding(.horizontal, 20) }
            HStack {
                Button(runs ? "Stop Them Now" : "Start Them Now") {
                    Core.run("runSchedule", ["on": !runs])
                    dismiss()
                }
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save", action: save)
                    .keyboardShortcut(.defaultAction).buttonStyle(SweepButton()).disabled(problem != nil)
            }
            .padding(20)
        }
        .frame(width: 480)
        .branded()
    }

    private func save() {
        Core.run("schedule", [
            "at_once": atOnce,
            "schedule": [
                "enabled": schedule.enabled, "start_min": schedule.start as Any? ?? NSNull(),
                "stop_min": schedule.stop as Any? ?? NSNull(), "days": schedule.days,
                "once_date": schedule.once as Any? ?? NSNull(),
            ] as [String: Any],
        ])
        dismiss()
    }

    private func time(_ name: String, _ minute: Binding<Int?>, else usual: Int) -> some View {
        HStack {
            Toggle(name, isOn: Binding(get: { minute.wrappedValue != nil }, set: { minute.wrappedValue = $0 ? usual : nil }))
                .toggleStyle(.checkbox)
            Spacer()
            if minute.wrappedValue != nil {
                DatePicker(name, selection: minute.time, displayedComponents: .hourAndMinute)
                    .labelsHidden()
                    // Minutes of a day without a place, so that no change to summer time gets between.
                    .environment(\.timeZone, .gmt)
            }
        }
    }
}

extension Int? {
    fileprivate var time: Date {
        get { Date(timeIntervalSince1970: Double((self ?? 0) * 60)) }
        set { self = Int(newValue.timeIntervalSince1970 / 60) % 1440 }
    }
}

extension Int {
    /// Monday is 0.
    fileprivate subscript(day d: Int) -> Bool {
        get { self >> d & 1 == 1 }
        set { self = newValue ? self | 1 << d : self & ~(1 << d) }
    }
}

extension [Int]? {
    /// Year, month and day, as the engine counts them whatever calendar the user has.
    fileprivate var date: Date {
        get {
            guard let d = self, d.count == 3 else { return .now }
            let parts = DateComponents(year: d[0], month: d[1], day: d[2], hour: 12)
            return Calendar(identifier: .gregorian).date(from: parts) ?? .now
        }
        set {
            let c = Calendar(identifier: .gregorian).dateComponents([.year, .month, .day], from: newValue)
            self = [c.year ?? 0, c.month ?? 0, c.day ?? 0]
        }
    }
    fileprivate var isNone: Bool {
        get { self == nil }
        set { if newValue { self = nil } else { date = .now } }
    }
}
