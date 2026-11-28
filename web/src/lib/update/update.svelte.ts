// Which Odoo server the "Update module" dialog is open for.

export interface UpdateTarget {
  project: string
  instance: string
}

export class UpdateDialogStore {
  target = $state<UpdateTarget | null>(null)

  show(project: string, instance: string): void {
    this.target = { project, instance }
  }

  hide(): void {
    this.target = null
  }
}
