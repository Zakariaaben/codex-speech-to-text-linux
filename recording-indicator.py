#!/usr/bin/env python3
"""
Recording indicator overlay - shows visual feedback for recording/transcribing states.
- Recording: pulsing red dot
- Transcribing: three jumping red dots

Usage:
  recording-indicator.py [recording|transcribing]
  
Send SIGUSR1 to switch to transcribing state.
Send SIGTERM to close.
"""
import gi
gi.require_version('Gtk', '3.0')
from gi.repository import Gtk, Gdk, GLib
import cairo
import math
import signal
import sys

class RecordingIndicator(Gtk.Window):
    def __init__(self, initial_state="recording"):
        super().__init__(type=Gtk.WindowType.POPUP)
        
        # State: "recording" or "transcribing"
        self.state = initial_state
        
        # Window properties
        self.set_decorated(False)
        self.set_keep_above(True)
        self.set_skip_taskbar_hint(True)
        self.set_skip_pager_hint(True)
        self.set_accept_focus(False)
        self.set_app_paintable(True)
        
        # Size
        self.width = 80
        self.height = 32
        self.padding_bottom = 40
        self.set_default_size(self.width, self.height)
        
        # Position at bottom center
        self.position_window()
        
        # Transparency
        screen = self.get_screen()
        visual = screen.get_rgba_visual()
        if visual:
            self.set_visual(visual)
        
        # Animation state
        self.phase = 0.0
        
        # Drawing area
        self.drawing_area = Gtk.DrawingArea()
        self.drawing_area.connect('draw', self.on_draw)
        self.add(self.drawing_area)
        
        # Click-through (input passthrough)
        self.input_shape_combine_region(cairo.Region())
        
        # Start animation
        GLib.timeout_add(25, self.animate)
        
        self.show_all()
    
    def position_window(self):
        display = Gdk.Display.get_default()
        monitor = display.get_primary_monitor() or display.get_monitor(0)
        geometry = monitor.get_geometry()
        scale = monitor.get_scale_factor()
        
        x = geometry.x + (geometry.width - self.width) // 2
        y = geometry.y + geometry.height - self.height - self.padding_bottom
        self.move(x, y)
    
    def set_state(self, state):
        self.state = state
        self.phase = 0.0
        self.drawing_area.queue_draw()
    
    def animate(self):
        if self.state == "recording":
            self.phase += 0.08
        else:  # transcribing
            self.phase += 0.15
        
        if self.phase > 2 * math.pi:
            self.phase -= 2 * math.pi
        
        self.drawing_area.queue_draw()
        return True
    
    def on_draw(self, widget, cr):
        # Clear background
        cr.set_operator(cairo.OPERATOR_CLEAR)
        cr.paint()
        cr.set_operator(cairo.OPERATOR_OVER)
        
        if self.state == "recording":
            self.draw_recording(cr)
        else:
            self.draw_transcribing(cr)
        
        return False
    
    def draw_recording(self, cr):
        """Draw a single pulsing red dot"""
        # Calculate pulse (0.7 to 1.0)
        pulse = 0.85 + 0.15 * math.sin(self.phase)
        
        center_x = self.width / 2
        center_y = self.height / 2
        base_radius = 10
        radius = base_radius * pulse
        
        # Outer glow
        glow_radius = radius + 6
        gradient = cairo.RadialGradient(center_x, center_y, radius, center_x, center_y, glow_radius)
        gradient.add_color_stop_rgba(0, 1.0, 0.2, 0.2, 0.5 * pulse)
        gradient.add_color_stop_rgba(1, 1.0, 0.2, 0.2, 0.0)
        cr.set_source(gradient)
        cr.arc(center_x, center_y, glow_radius, 0, 2 * math.pi)
        cr.fill()
        
        # Main dot
        cr.set_source_rgba(1.0, 0.15, 0.15, 0.95)
        cr.arc(center_x, center_y, radius, 0, 2 * math.pi)
        cr.fill()
        
        # Inner highlight
        cr.set_source_rgba(1.0, 0.5, 0.5, 0.4)
        cr.arc(center_x - 2, center_y - 2, radius * 0.35, 0, 2 * math.pi)
        cr.fill()
    
    def draw_transcribing(self, cr):
        """Draw three jumping dots"""
        dot_radius = 6
        spacing = 20
        center_y = self.height / 2
        
        for i in range(3):
            # Each dot has a phase offset
            dot_phase = self.phase - (i * 0.7)
            
            # Bounce effect (only positive part of sin)
            bounce = max(0, math.sin(dot_phase)) * 8
            
            center_x = self.width / 2 + (i - 1) * spacing
            y = center_y - bounce
            
            # Scale based on bounce
            scale = 1.0 + bounce * 0.02
            r = dot_radius * scale
            
            # Glow
            glow_radius = r + 4
            gradient = cairo.RadialGradient(center_x, y, r, center_x, y, glow_radius)
            gradient.add_color_stop_rgba(0, 1.0, 0.2, 0.2, 0.4)
            gradient.add_color_stop_rgba(1, 1.0, 0.2, 0.2, 0.0)
            cr.set_source(gradient)
            cr.arc(center_x, y, glow_radius, 0, 2 * math.pi)
            cr.fill()
            
            # Dot
            alpha = 0.7 + bounce * 0.03
            cr.set_source_rgba(1.0, 0.15, 0.15, min(1.0, alpha))
            cr.arc(center_x, y, r, 0, 2 * math.pi)
            cr.fill()
            
            # Highlight
            cr.set_source_rgba(1.0, 0.5, 0.5, 0.3)
            cr.arc(center_x - 1.5, y - 1.5, r * 0.35, 0, 2 * math.pi)
            cr.fill()


def main():
    # Initial state from command line
    initial_state = "recording"
    if len(sys.argv) > 1 and sys.argv[1] in ("recording", "transcribing"):
        initial_state = sys.argv[1]
    
    indicator = RecordingIndicator(initial_state)
    
    # Handle SIGUSR1 to switch to transcribing
    def on_sigusr1(*args):
        GLib.idle_add(lambda: indicator.set_state("transcribing"))
    
    # Handle SIGTERM/SIGINT for clean exit
    def on_exit(*args):
        Gtk.main_quit()
    
    signal.signal(signal.SIGUSR1, on_sigusr1)
    signal.signal(signal.SIGTERM, on_exit)
    signal.signal(signal.SIGINT, on_exit)
    
    Gtk.main()

if __name__ == '__main__':
    main()
