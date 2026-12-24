"""Tiny settings editor for Rubber Ring OBS Companion."""
from __future__ import annotations
import json
from pathlib import Path
import tkinter as tk
from tkinter import ttk, messagebox
from companion_config import DEFAULTS

CONFIG = Path.home()/".rubber_ring"/"obs_companion.json"

class Settings(tk.Tk):
    def __init__(self):
        super().__init__(); self.title("Rubber Ring — OBS Companion"); self.resizable(False, False)
        self.vars={}
        try: cfg={**DEFAULTS, **json.loads(CONFIG.read_text(encoding="utf-8"))}
        except Exception: cfg=DEFAULTS
        frame=ttk.Frame(self,padding=16);frame.grid(sticky="nsew")
        fields=[("OBS host","host"),("WebSocket port","port"),("WebSocket password","password"),("Rubber Ring API","event_hub"),("Notification duration","duration"),("Microphone input name (blank = all)","mic_input")]
        for row,(label,key) in enumerate(fields):
            ttk.Label(frame,text=label).grid(row=row,column=0,sticky="w",pady=4)
            var=tk.StringVar(value=str(cfg.get(key,"")));self.vars[key]=var
            entry=ttk.Entry(frame,textvariable=var,width=34,show="*" if key=="password" else "")
            entry.grid(row=row,column=1,sticky="ew",pady=4)
        self.enabled={}
        for i,key in enumerate(DEFAULTS["enabled"],start=len(fields)):
            var=tk.BooleanVar(value=cfg.get("enabled",{}).get(key,True));self.enabled[key]=var
            ttk.Checkbutton(frame,text=key.replace("_"," ").title(),variable=var).grid(row=i,column=0,columnspan=2,sticky="w")
        self.sounds=tk.BooleanVar(value=cfg.get("sounds",True))
        ttk.Checkbutton(frame,text="Enable notification sounds",variable=self.sounds).grid(row=len(fields)+len(self.enabled),column=0,columnspan=2,sticky="w",pady=5)
        rule_row=len(fields)+len(self.enabled)+1
        ttk.Label(frame,text="Event style rules (JSON: priority, duration, color, sound, layers)").grid(row=rule_row,column=0,columnspan=2,sticky="w")
        self.rules=tk.Text(frame,width=68,height=11,wrap="none")
        self.rules.grid(row=rule_row+1,column=0,columnspan=2,sticky="ew")
        self.rules.insert("1.0",json.dumps(cfg.get("event_styles",{}),indent=2))
        ttk.Button(frame,text="Save settings",command=self.save).grid(row=rule_row+2,column=0,columnspan=2,sticky="ew",pady=(10,0))
    def save(self):
        try:
            cfg={"host":self.vars["host"].get().strip(),"port":int(self.vars["port"].get()),
                 "password":self.vars["password"].get(),"event_hub":self.vars["event_hub"].get().strip(),
                 "duration":float(self.vars["duration"].get()),"enabled":{k:v.get() for k,v in self.enabled.items()},
                 "sounds":self.sounds.get(),"mic_input":self.vars["mic_input"].get().strip(),
                 "event_styles":json.loads(self.rules.get("1.0","end").strip() or "{}"),"source_id":"obs-companion"}
            if not cfg["host"] or not (1<=cfg["port"]<=65535): raise ValueError("Enter a valid host and port")
            CONFIG.parent.mkdir(parents=True,exist_ok=True);CONFIG.write_text(json.dumps(cfg,indent=2),encoding="utf-8")
            messagebox.showinfo("Saved","OBS Companion settings saved.")
        except Exception as exc: messagebox.showerror("Invalid settings",str(exc))

if __name__=="__main__": Settings().mainloop()
